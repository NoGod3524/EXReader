// SPDX-License-Identifier: MIT

//! Page-local appearance selection, synthesis and visibility rewriting for
//! the raster and drawing interpreters. Only a private, disposable revision
//! ever contains synthesized form streams.

mod shape;
mod synth;
mod text;
mod visibility;

use std::collections::HashSet;

use exreader_core::error::{Control, Error, Limits, Result, Stage, check_cancelled, poll_control};
use hayro_interpret::InterpreterSettings;
use hayro_interpret::kurbo::{Affine, Rect};
use hayro_syntax::content::UntypedIter;

use crate::edit::{
    EditDocument as Doc, PdfDict as Dict, PdfKind as Kind, PdfStream, PdfValue as Value,
    RevisionWriter as Writer, format_pdf_real as real,
};
use crate::ocg::{self, OcgViewState};

#[derive(Clone, Copy)]
pub(crate) struct View<'a> {
    pub page: usize,
    pub zoom: f64,
    pub rotation: u32,
    pub font: bool,
    pub settings: &'a InterpreterSettings,
}

fn malformed() -> Error {
    Error::format("Malformed PDF annotation appearance")
}

fn number(v: &Value) -> Result<f64> {
    let n = v.as_number().ok_or_else(malformed)?;
    if !n.is_finite() || n.abs() > Limits::MAX_COORD {
        return Err(Error::limit("PDF appearance coordinate exceeds limit"));
    }
    Ok(n)
}

fn numbers(doc: &mut Doc<'_>, v: &Value) -> Result<Vec<f64>> {
    let items = v.as_array().ok_or_else(malformed)?;
    if items.len() > 131_072 {
        return Err(Error::limit("PDF annotation point count exceeds limit"));
    }
    items.iter().map(|v| number(&doc.resolve(v)?)).collect()
}

fn array<const N: usize>(doc: &mut Doc<'_>, dict: &Dict, key: &[u8]) -> Result<[f64; N]> {
    let value = doc.dict_get(dict, key)?.ok_or_else(malformed)?;
    numbers(doc, &value)?.try_into().map_err(|_| malformed())
}

fn values(ns: impl IntoIterator<Item = f64>) -> Value {
    Value::array(ns.into_iter().map(Value::real).collect())
}

fn dictionary<const N: usize>(pairs: [(&[u8], Value); N]) -> Dict {
    let mut d = Dict::new();
    for (k, v) in pairs {
        d.insert(k, v);
    }
    d
}

fn get_name<'a>(d: &'a Dict, key: &[u8]) -> &'a [u8] {
    d.get(key).and_then(Value::as_name).unwrap_or_default()
}

fn put(writer: &mut Writer<'_>, v: &Value) -> Result<Value> {
    let id = writer.reserve_id()?;
    writer.append_value(id, 0, v)?;
    Ok(Value::reference(id, 0))
}

fn rect([x, y, u, v]: [f64; 4]) -> Rect {
    Rect::new(x, y, u, v).abs()
}

fn bounds(r: Rect) -> Value {
    values([r.x0, r.y0, r.x1, r.y1])
}

enum NormalAp {
    Stream(Value, PdfStream),
    Absent,
    Skip,
}

pub(crate) fn prepare(
    doc: &mut Doc<'_>,
    writer: &mut Writer<'_>,
    view: &OcgViewState,
    params: View<'_>,
    control: Option<&Control<'_>>,
) -> Result<()> {
    let mut page = doc
        .pages()?
        .into_iter()
        .nth(params.page)
        .ok_or_else(|| Error::argument("Invalid PDF page"))?;
    let mut layers = visibility::Layers::new(view, control);
    let page_dirty = layers.page(doc, writer, &mut page.dict)?;
    let page_resources = page.dict.get(b"Resources").cloned();
    let page_snapshot = page.dict.clone();

    let has_annots = page.dict.contains(b"Annots");
    let annots = doc.page_annotations_raw(&page)?;
    if !has_annots && annots.is_empty() {
        if page_dirty {
            writer.append_value(page.id, page.generation, &Value::dict(page.dict))?;
        }
        return Ok(());
    }

    let catalog = doc.catalog()?.into_dict().ok_or_else(malformed)?;
    let form = doc
        .dict_get(&catalog, b"AcroForm")?
        .and_then(Value::into_dict)
        .unwrap_or_default();
    let need_appearances = doc
        .dict_get(&form, b"NeedAppearances")?
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let mut painter = text::TextPainter::new(params.settings, params.font);

    let mut kept = Vec::new();
    for (index, raw) in annots.into_iter().enumerate() {
        poll_control(control, Stage::Render, (index + 1) as u64, 0)?;
        check_cancelled(control)?;
        let annot_id = Doc::reference_id(&raw).map(|(id, _)| id);
        let Ok(annot) = doc.resolve(&raw) else {
            continue;
        };
        let Some(d) = annot.into_dict() else {
            continue;
        };
        let flags = doc
            .dict_get(&d, b"F")?
            .and_then(|v| v.as_int())
            .unwrap_or(0);
        let kind = get_name(&d, b"Subtype").to_vec();
        let known = synth::is_known_standard_subtype(&kind);
        let synthesizable = synth::is_synthesizable_subtype(&kind);
        if flags & 0x22 != 0
            || (flags & 0x01 != 0 && !known)
            || !ocg::annotation_visible(doc, view, &d, control)?
        {
            continue;
        }

        let normal = normal_appearance(doc, annot_id, &d, &kind, need_appearances)?;
        match normal {
            NormalAp::Skip => continue,
            NormalAp::Absent if !synthesizable || !d.contains(b"Rect") => continue,
            _ => {}
        }
        let area = rect(array(doc, &d, b"Rect")?);
        if area.is_zero_area() {
            continue;
        }
        let anchor = (area.x0, area.y1);
        let angle = if flags & 16 != 0 {
            f64::from(params.rotation).to_radians()
        } else {
            0.0
        };
        let inverse_zoom = if flags & 8 != 0 && params.zoom > 0.0 {
            1.0 / params.zoom
        } else {
            1.0
        };
        let correction = Affine::translate(anchor)
            * Affine::rotate(angle)
            * Affine::scale(inverse_zoom)
            * Affine::translate((-area.x0, -area.y1));
        let fitted = correction.transform_rect_bbox(area);

        let generated = matches!(normal, NormalAp::Absent);
        let appearance = match normal {
            NormalAp::Stream(reference, mut stream) => {
                let Some(bbox) = validate(doc, &stream, control)? else {
                    continue;
                };
                if !ocg::annotation_visible(doc, view, &stream.dict, control)? {
                    continue;
                }
                let mut stream_changed = false;
                if stream.dict.get(b"Resources").is_none_or(Value::is_null) {
                    if let Some(ref res) = page_resources {
                        stream.dict.insert(b"Resources", res.clone());
                        stream_changed = true;
                    }
                } else {
                    stream_changed |= layers.resources(doc, writer, &mut stream.dict, 0)?;
                }
                let reference = if stream_changed
                    || stream.dict.contains(b"OC")
                    || !stream.dict.contains(b"Subtype")
                {
                    stream.dict.remove(b"OC");
                    stream.dict.insert(b"Subtype", Value::name(b"Form"));
                    put(writer, &Value::new(Kind::Stream(stream)))?
                } else {
                    reference
                };
                if flags & 0x18 == 0 {
                    reference
                } else {
                    let fit = Affine::translate((area.x0, area.y0))
                        * Affine::scale_non_uniform(
                            area.width() / bbox.width(),
                            area.height() / bbox.height(),
                        )
                        * Affine::translate((-bbox.x0, -bbox.y0));
                    let mut wrapper = Content::default();
                    wrapper.resources.insert(
                        b"XObject",
                        Value::dict(dictionary([(b"Original", reference)])),
                    );
                    wrapper.data = format!("{} cm /Original Do\n", operands(&fit.as_coeffs()));
                    wrapper.finish(writer, area, correction)?
                }
            }
            NormalAp::Absent => {
                let Some(content) = synth::synthesize(
                    doc,
                    annot_id,
                    &d,
                    &kind,
                    area,
                    &form,
                    &page_snapshot,
                    &mut painter,
                    control,
                )?
                else {
                    continue;
                };
                content.finish(writer, area, correction)?
            }
            NormalAp::Skip => continue,
        };
        kept.push(Value::dict(dictionary([
            (b"Rect", bounds(fitted)),
            // Only the temporary render view carries this marker. A generated
            // border uses the annotation pen, not a PDF content hairline.
            (b"EXReaderGenerated", Value::bool(generated)),
            (b"AP", Value::dict(dictionary([(b"N", appearance)]))),
        ])));
    }
    page.dict.insert(b"Annots", Value::array(kept));
    writer.append_value(page.id, page.generation, &Value::dict(page.dict))
}

fn normal_appearance(
    doc: &mut Doc<'_>,
    annot_id: Option<u32>,
    d: &Dict,
    kind: &[u8],
    need_appearances: bool,
) -> Result<NormalAp> {
    let Some(ap) = doc.dict_get(d, b"AP")?.and_then(Value::into_dict) else {
        return Ok(NormalAp::Absent);
    };
    let Some(raw) = ap.get(b"N") else {
        return Ok(NormalAp::Absent);
    };
    let n = doc.resolve(raw)?;
    match n.kind {
        Kind::Stream(stream) => Ok(NormalAp::Stream(raw.clone(), stream)),
        Kind::Dict(states) => {
            if states.entries().is_empty() {
                return Ok(NormalAp::Absent);
            }
            let as_key = doc
                .dict_get(d, b"AS")?
                .and_then(|v| v.as_name().map(<[u8]>::to_vec));
            let inherited_v = if kind == b"Widget" && (need_appearances || as_key.is_none()) {
                let (chain, _) = synth::field_chain(doc, annot_id, d)?;
                synth::inherited_get(doc, &chain, b"V")?
                    .and_then(|v| v.as_name().map(<[u8]>::to_vec))
            } else {
                None
            };
            let selected_key = if need_appearances && inherited_v.is_some() {
                inherited_v
            } else {
                as_key.or(inherited_v)
            };
            let Some(key) = selected_key else {
                return Ok(NormalAp::Skip);
            };
            let Some(selected) = states.get(&key) else {
                return Ok(NormalAp::Skip);
            };
            let reference = selected.clone();
            let resolved = doc.resolve(&reference)?;
            Ok(match resolved.kind {
                Kind::Stream(stream) => NormalAp::Stream(reference, stream),
                _ => NormalAp::Skip,
            })
        }
        _ => Ok(NormalAp::Absent),
    }
}

fn validate(
    doc: &mut Doc<'_>,
    stream: &PdfStream,
    control: Option<&Control<'_>>,
) -> Result<Option<Rect>> {
    let d = &stream.dict;
    let area = rect(array(doc, d, b"BBox")?);
    if area.width() == 0.0 && area.height() == 0.0 {
        return Ok(None);
    }
    let matrix = if d.contains(b"Matrix") {
        Affine::new(array(doc, d, b"Matrix")?)
    } else {
        Affine::IDENTITY
    };
    let bbox = matrix.transform_rect_bbox(area);
    if area.is_zero_area()
        || bbox.is_zero_area()
        || matrix.determinant() == 0.0
        || (d.contains(b"Subtype") && get_name(d, b"Subtype") != b"Form")
        || doc
            .dict_get(d, b"FormType")?
            .is_some_and(|v| v.as_int() != Some(1))
        || doc
            .dict_get(d, b"Resources")?
            .is_some_and(|v| v.as_dict().is_none())
    {
        return Err(malformed());
    }
    if let Some(group) = doc.dict_get(d, b"Group")? {
        let g = group.as_dict().ok_or_else(malformed)?;
        for key in [b"I", b"K"] {
            if doc.dict_get(g, key)?.is_some_and(|v| v.as_bool().is_none()) {
                return Err(malformed());
            }
        }
    }
    let data = crate::edit::decode_stream_data(d, &stream.data)?;
    let mut ops = UntypedIter::new(&data);
    let mut depth = 0usize;
    let mut text = false;
    while let Some(op) = ops.next() {
        check_cancelled(control)?;
        match &**op.operator {
            b"q" => depth += 1,
            b"Q" => depth = depth.checked_sub(1).ok_or_else(malformed)?,
            b"BT" if !text => text = true,
            b"ET" if text => text = false,
            b"BT" | b"ET" => return Err(malformed()),
            _ => {}
        }
    }
    if depth != 0 || text {
        return Err(malformed());
    }
    Ok(Some(bbox))
}

fn operands(ns: &[f64]) -> String {
    ns.iter().copied().map(real).collect::<Vec<_>>().join(" ")
}

#[derive(Default)]
struct Content {
    data: String,
    resources: Dict,
}

impl Content {
    fn finish(self, writer: &mut Writer<'_>, area: Rect, matrix: Affine) -> Result<Value> {
        if self.data.len() > 64 * 1024 * 1024 {
            return Err(Error::limit("PDF appearance exceeds 64 MiB"));
        }
        let dict = dictionary([
            (b"Type", Value::name(b"XObject")),
            (b"Subtype", Value::name(b"Form")),
            (b"BBox", bounds(area)),
            (b"Matrix", values(matrix.as_coeffs())),
            (b"Resources", Value::dict(self.resources)),
        ]);
        put(
            writer,
            &Value::new(Kind::Stream(PdfStream {
                dict,
                data: self.data.into_bytes().into(),
            })),
        )
    }
}
