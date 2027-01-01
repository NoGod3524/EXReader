// SPDX-License-Identifier: MIT
//! Built-in fixed readers. Memory and font sources are copied during open.
//! A range source is retained by an opaque synchronous document until free.
use crate::{
    fixed::{Backend, Gate, Sink, give_fixed},
    pdf_draw::Commands,
    raw::*,
    support::*,
};
use exreader_core::{
    error::{Control, Error, Limits, Result, check_cancelled},
    fixed::{FixedDocument, FixedPage, RenderOptions},
    source::{ByteSource, FileSource, read_exact_at},
    viewport::{Viewport, multiply_matrix},
};
use exreader_fixed::{
    FixedDocumentKind, FixedFormat, PptxDocument, detect_fixed_format, open_fixed_memory,
    open_fixed_path,
};
use exreader_pdf::{
    PdfDocument, PdfFallbackFont, PdfOpenOptions, PdfSecurityInfo, PdfSourceDocument,
    PdfSourceOptions,
};
use std::{
    ffi::{c_char, c_void},
    mem::offset_of,
    rc::Rc,
    sync::Arc,
};

mod presentation;

struct Reader(exr_byte_source);
// SAFETY: the host promises to serialize document access. No reader escapes
// this module's opaque handle, and the SDK never starts a worker for reads.
unsafe impl Send for Reader {}
// SAFETY: synchronous reads borrow the host context under the handle's gate.
unsafe impl Sync for Reader {}
impl ByteSource for Reader {
    fn size(&self) -> u64 {
        self.0.size
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        let read = self
            .0
            .read
            .ok_or_else(|| Error::argument("Missing PDF source callback"))?;
        let mut n = 0;
        // SAFETY: buf is exclusively borrowed; the callback may fill up to
        // its declared capacity. Validate the returned count independently.
        let result = unsafe {
            read(
                self.0.context,
                offset,
                buf.as_mut_ptr().cast(),
                buf.len(),
                &mut n,
            )
        };
        callback(result, &exr_error::default())?;
        if n > buf.len() {
            return Err(Error::io("PDF source over-reported a read"));
        }
        Ok(n)
    }
}

impl Backend for PdfDocument {
    fn draw(
        &self,
        page: usize,
        matrix: [f64; 6],
        sink: Sink<'_>,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let mut commands = Commands::new(sink, control);
        self.draw(page, matrix, &mut commands, control)?;
        commands.finish()
    }
    fn memory_size(&self) -> usize {
        self.memory_size()
    }
}
impl Backend for PdfSourceDocument<'static> {
    fn page_info(&self, index: usize, c: Option<&Control<'_>>) -> Result<FixedPage> {
        self.page_at_with_control(index, c)
    }
    fn draw(
        &self,
        page: usize,
        matrix: [f64; 6],
        sink: Sink<'_>,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let mut commands = Commands::new(sink, control);
        self.draw(page, matrix, &mut commands, control)?;
        commands.finish()
    }
    fn memory_size(&self) -> usize {
        self.memory_size()
    }
}
impl Backend for FixedDocumentKind {
    fn has_text_provider(&self) -> bool {
        // Slide drawing exposes no SDK text callback. Comics have one that
        // returns an empty owned snapshot, which the legacy API preserves.
        matches!(self, Self::Cbz(_))
    }
    fn memory_size(&self) -> usize {
        size_of::<Self>() + self.title().len()
    }
    fn draw(
        &self,
        page: usize,
        matrix: [f64; 6],
        sink: Sink<'_>,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        match self {
            Self::Ppt(doc) => {
                return doc.draw(
                    page,
                    matrix,
                    &mut presentation::Target::new(sink, control),
                    control,
                );
            }
            Self::Pptx(doc) => {
                return doc.draw(
                    page,
                    matrix,
                    &mut presentation::Target::new(sink, control),
                    control,
                );
            }
            Self::Cbz(_) => {}
        }
        let view = Viewport::new(&self.page_at(page)?.geometry, 1.)?;
        let commands = Commands::new(sink, control);
        if commands.wants_image() {
            let bitmap = self.render(page, 1., &RenderOptions::default(), control)?;
            commands.bitmap(bitmap, multiply_matrix(matrix, view.inverse))?;
        }
        commands.finish()
    }
}
enum Input<'a> {
    File(&'a str),
    Memory(exr_format, &'a [u8]),
    Source(exr_byte_source),
}
pub(crate) unsafe fn options(p: *const exr_fixed_open_options) -> Result<exr_fixed_open_options> {
    if p.is_null() {
        return Ok(Default::default());
    }
    let sizes = [
        offset_of!(exr_fixed_open_options, pdf_password),
        offset_of!(exr_fixed_open_options, pdf_password_size),
        offset_of!(exr_fixed_open_options, pdf_security),
        size_of::<exr_fixed_open_options>(),
    ];
    // SAFETY: only initialized fields in complete historical prefixes are read.
    unsafe {
        let size = *input(p.cast::<usize>())?;
        if size < size_of::<exr_fixed_open_options>() && !sizes.contains(&size) {
            return Err(Error::argument("Incomplete fixed options field"));
        }
        let opts = versioned(p, &sizes)?;
        if !opts.pdf_security.is_null()
            && *input(opts.pdf_security.cast::<usize>())? != size_of::<exr_pdf_security_info>()
        {
            return Err(Error::argument("Invalid security record size"));
        }
        Ok(opts)
    }
}
pub(crate) unsafe fn pdf_options(o: &exr_fixed_open_options) -> Result<PdfOpenOptions> {
    // SAFETY: borrowed handles are read only during open. Options retain shared font bytes.
    unsafe {
        let mut opts = PdfOpenOptions::default().host_fonts_only();
        if !o.pdf_password.is_null() || o.pdf_password_size != 0 {
            opts.password = Some(text(o.pdf_password.cast(), o.pdf_password_size, 1024)?.into());
        }
        if !o.fallback_font.is_null() {
            let font = get(o.fallback_font)?;
            let fonts = (0..font.count())
                .map(|i| {
                    let (bytes, index) = font.shared_source(i)?;
                    Ok(PdfFallbackFont::from_shared(bytes, index))
                })
                .collect::<Result<Vec<_>>>()?;
            opts = opts.with_fallback_fonts(&fonts)?;
        }
        Ok(opts)
    }
}
enum FileReader {
    Fixed,
    PresentationZip,
    Pdf(FileSource),
}

// The native path API reserves three extensions, then checks the OLE and
// ZIP signatures. All other paths go through the PDF reader, including
// extensionless files and PDFs with a bounded transport prefix.
fn file_reader(path: &str, control: Option<&Control<'_>>) -> Result<FileReader> {
    check_cancelled(control)?;
    if detect_fixed_format(path).is_some() {
        return Ok(FileReader::Fixed);
    }
    // This is a random-access handle. Only the in-memory reader may
    // materialize the whole file, and it still enforces MAX_INPUT.
    let source = FileSource::open_with_limit(path, i32::MAX as u64)?;
    let mut header = [0u8; 8];
    let n = source.size().min(8) as usize;
    read_exact_at(&source, 0, &mut header[..n], control)?;
    if header == [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1] {
        return Ok(FileReader::Fixed);
    }
    if header.starts_with(b"PK") {
        // Require presentation content types. The native SDK only
        // selects the comic reader for an explicit CBZ extension.
        return Ok(FileReader::PresentationZip);
    }
    Ok(FileReader::Pdf(source))
}

unsafe fn open(
    reader: Input<'_>,
    p: *const exr_fixed_open_options,
    out: &mut *mut exr_fixed_document,
) -> Result<String> {
    // SAFETY: writable output records and optional control are live until return.
    unsafe {
        let o = options(p)?;
        controlled(&o.control, |c| {
            let mut warning = String::new();
            let mut security = None;
            let mut fixed = |d: FixedDocumentKind| -> Box<dyn Backend> {
                warning = d.warnings().unwrap_or_default().to_owned();
                Box::new(d)
            };
            let backend: Box<dyn Backend> = match reader {
                Input::Memory(EXR_PDF, data) => {
                    let d = PdfDocument::open_reader_memory(data, &pdf_options(&o)?, c)?
                        .with_page_cache();
                    security = Some(d.security_info());
                    Box::new(d)
                }
                Input::Source(s) => {
                    let d = PdfSourceDocument::open_reader(
                        Arc::new(Reader(s)),
                        "",
                        &pdf_options(&o)?,
                        PdfSourceOptions {
                            chunk_size: s.chunk_size,
                            cache_budget: s.cache_budget,
                        },
                        c,
                    )?;
                    security = Some(d.security_info());
                    Box::new(d)
                }
                Input::File(path) => match file_reader(path, c)? {
                    FileReader::Fixed => fixed(open_fixed_path(path, c)?),
                    FileReader::PresentationZip => fixed(FixedDocumentKind::Pptx(
                        PptxDocument::open_path_with_control(path, c)?,
                    )),
                    FileReader::Pdf(file) => {
                        let opts = pdf_options(&o)?;
                        if file.size() > Limits::MAX_INPUT {
                            let title = std::path::Path::new(path)
                                .file_name()
                                .and_then(|name| name.to_str())
                                .unwrap_or_default();
                            let d = PdfSourceDocument::open_reader(
                                Arc::new(file),
                                title,
                                &opts,
                                PdfSourceOptions::default(),
                                c,
                            )?;
                            security = Some(d.security_info());
                            Box::new(d)
                        } else {
                            let d = PdfDocument::open_reader(path, &opts, c)?.with_page_cache();
                            security = Some(d.security_info());
                            Box::new(d)
                        }
                    }
                },
                Input::Memory(format, data) => fixed(open_fixed_memory(
                    match format {
                        EXR_CBZ => FixedFormat::Cbz,
                        EXR_PPT => FixedFormat::Ppt,
                        EXR_PPTX => FixedFormat::Pptx,
                        _ => return Err(Error::format("Not a fixed document format")),
                    },
                    data,
                    "",
                    c,
                )?),
            };
            check_cancelled(c)?;
            *out = give_fixed(backend, Rc::new(Gate::default()));
            if let Some(s) = security {
                set(o.pdf_security, security_info(s));
            }
            Ok(warning)
        })
    }
}
pub(crate) fn security_info(s: PdfSecurityInfo) -> exr_pdf_security_info {
    exr_pdf_security_info {
        struct_size: size_of::<exr_pdf_security_info>(),
        encrypted: s.encrypted.into(),
        revision: s.revision,
        key_bits: s.key_bits,
        owner_authenticated: s.owner_authenticated.into(),
        permissions: s.permissions,
        metadata_encrypted: s.metadata_encrypted.into(),
    }
}

const _: crate::contracts::exr_fixed_open = exr_fixed_open;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_open(
    path: *const c_char,
    options: *const exr_fixed_open_options,
    out: *mut *mut exr_fixed_document,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status_message(error, || {
            let p = output(out)?;
            open(Input::File(string(path)?), options, p)
        })
    }
}

const _: crate::contracts::exr_fixed_open_memory = exr_fixed_open_memory;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_open_memory(
    format: exr_format,
    data: *const c_void,
    size: usize,
    options: *const exr_fixed_open_options,
    out: *mut *mut exr_fixed_document,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status_message(error, || {
            let p = output(out)?;
            open(Input::Memory(format, bytes(data, size)?), options, p)
        })
    }
}

const _: crate::contracts::exr_fixed_open_source = exr_fixed_open_source;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_open_source(
    format: exr_format,
    source: *const exr_byte_source,
    options: *const exr_fixed_open_options,
    out: *mut *mut exr_fixed_document,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status_message(error, || {
            let p = output(out)?;
            if format != EXR_PDF {
                return Err(Error::unsupported("Only PDF supports range sources"));
            }
            open(Input::Source(*input(source)?), options, p)
        })
    }
}
