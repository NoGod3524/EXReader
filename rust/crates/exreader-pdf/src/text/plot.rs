// SPDX-License-Identifier: MIT
//! CAD label recovery. Invisible Identity-H text can mark a missing
//! symbol with CID FFFF. Correlate complete Tj runs with adjacent vector
//! drawings before replacing any bytes, preserving region and MCID offsets.
use super::{Control, Object, Result, UntypedIter, check_cancelled};

pub(super) const MAX_MARKS: usize = 256;
const MAX_RUN: usize = 16;
const MAX_PATH: usize = 64;

#[derive(Default)]
struct Path {
    ops: Vec<u8>,
    coords: [(f64, f64); 8],
}

impl Path {
    fn push(&mut self, op: u8, x: f64, y: f64) {
        if let Some(point) = self.coords.get_mut(self.ops.len()) {
            *point = (x, y);
        }
        if self.ops.len() < MAX_PATH {
            self.ops.push(op);
        }
    }

    // Equal source coordinates, not an approximation of rendered ink.
    #[allow(clippy::float_cmp)]
    fn symbol(&self, state: &Run) -> Option<&'static str> {
        let p = &self.coords;
        let positive = p[1].0 > p[0].0 && p[1].1 == p[0].1 && p[2].0 == p[1].0 && p[2].1 > p[0].1;
        match self.ops.as_slice() {
            b"mllllmlll"
                if positive
                    && p[3].0 == p[0].0
                    && p[2].1 == p[3].1
                    && p[6].0 < p[7].0
                    && p[6].1 == p[7].1 =>
            {
                Some("◪")
            }
            b"mllllclclclllclllcccclmlcc" if positive => Some("℄"),
            b"mcclcclllccccccclccccccclllll" | b"mclclllcccccccclcccccccclllll" => Some("℄"),
            b"mcclllcccccclllccccmlccccccmcccclcc"
                if state.slots.as_slice() == [(2, 3)] && state.fills == 2 =>
            {
                Some("⌀")
            }
            b"mccccclcccccllllllllmllllmlllccccclllmcccccl" => Some("B/L"),
            b"mllllll"
                if p[1].0 < p[0].0
                    && p[1].1 == p[0].1
                    && p[2].1 > p[0].1
                    && p[2].0 > p[1].0
                    && p[5].1 < p[0].1
                    && p[5].0 == p[0].0 =>
            {
                Some("∠")
            }
            shape
                if state.slots.iter().any(|&(index, previous)| {
                    index == state.fills && (36..=61).contains(&previous)
                }) =>
            {
                match shape {
                    b"mlllllllllll" => Some("₁"),
                    b"mccccccclcccccccllll" => Some("₂"),
                    b"mlccccccclccccccclllccccccclccccccc" => Some("₃"),
                    b"mlllllllllllmlll" => Some("₄"),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

#[derive(Default)]
struct Run {
    slots: Vec<(usize, u16)>,
    advance: usize,
    previous: u16,
    fills: usize,
    found: Vec<&'static str>,
    last: Option<&'static str>,
    angle: bool,
    figure: Option<usize>,
    path: Path,
}

impl Run {
    fn add_text(&mut self, bytes: &[u8]) -> bool {
        let (codes, tail) = bytes.as_chunks::<2>();
        if !tail.is_empty() {
            return true;
        }
        for (i, code) in codes.iter().enumerate() {
            let cid = u16::from_be_bytes(*code);
            if cid == u16::MAX {
                if self.slots.len() == MAX_RUN {
                    return false;
                }
                self.slots.push((self.advance, self.previous));
                self.angle = i + 1 == codes.len() && self.previous == 3;
            }
            if cid != 3 {
                self.advance += 1;
            }
            if cid < 98 && b"ij=!:;\"?%".contains(&(code[1] + 29)) {
                self.advance += 1;
            }
            self.previous = cid;
        }
        true
    }

    fn finish(&mut self, results: &mut Vec<Option<&'static str>>) {
        if self.slots.len() == self.found.len() {
            results.extend(self.found.iter().copied().map(Some));
        } else if self.slots.len() == 1
            && self.found.is_empty()
            && self.angle
            && self.last == Some("∠")
        {
            results.push(self.last);
        } else {
            results.resize(results.len() + self.slots.len(), None);
        }
        *self = Self::default();
    }
    fn paint(&mut self) -> bool {
        self.last = self.path.symbol(self);
        if let Some(symbol) = self.last
            && symbol != "∠"
            && (self.figure.is_some() || matches!(symbol, "℄" | "⌀"))
        {
            if self.found.len() == MAX_RUN {
                return false;
            }
            self.found.push(symbol);
        }
        self.path.ops.clear();
        self.fills += 1;
        true
    }
}

pub(super) fn recover(
    content: &[u8],
    marks: &[usize],
    text: &mut String,
    control: Option<&Control<'_>>,
) -> Result<()> {
    if marks.len() > MAX_MARKS || content.len() > 16 * 1024 * 1024 {
        return Ok(());
    }
    let mut run = Run::default();
    let mut results = Vec::with_capacity(marks.len());
    let mut inside = false;
    let mut depth = 0_usize;
    let mut ops = UntypedIter::new(content);
    let mut steps = 0_usize;
    while let Some(op) = ops.next() {
        if steps.is_multiple_of(256) {
            check_cancelled(control)?;
        }
        steps += 1;
        let mut args = op.operands();
        match &**op.operator {
            b"BT" => {
                run.finish(&mut results);
                inside = true;
            }
            b"ET" => inside = false,
            b"Tj" if inside => {
                if let Some(Object::String(data)) = args.next()
                    && args.next().is_none()
                    && (!run.add_text(data.as_bytes())
                        || run.slots.len() + results.len() > marks.len())
                {
                    return Ok(());
                }
            }
            b"BMC" | b"BDC" => {
                depth += 1;
                if !inside
                    && !run.slots.is_empty()
                    && matches!(args.next(),Some(Object::Name(n)) if matches!(n.as_ref(),b"Span"|b"Figure"))
                    && args.next().is_some()
                    && args.next().is_none()
                {
                    run.figure = Some(depth);
                }
            }
            b"EMC" => {
                if run.figure == Some(depth) {
                    run.finish(&mut results);
                }
                depth = depth.saturating_sub(1);
            }
            _ if inside || run.slots.is_empty() => {}
            b"n" | b"S" => run.path.ops.clear(),
            b"f*" => {
                if !run.paint() {
                    return Ok(());
                }
            }
            key @ (b"m" | b"l" | b"c") => {
                let (Some(Object::Number(x)), Some(Object::Number(y))) = (args.next(), args.next())
                else {
                    return Ok(());
                };
                if args.count() != if key == b"c" { 4 } else { 0 } {
                    return Ok(());
                }
                run.path.push(key[0], x.as_f64(), y.as_f64());
            }
            _ if !run.path.ops.is_empty() => run.path.ops.resize(MAX_PATH, 0),
            _ => {}
        }
    }
    run.finish(&mut results);
    if marks.len() == results.len() {
        for (&start, symbol) in marks.iter().zip(results) {
            if let Some(value) = symbol
                && text.get(start..start + 3) == Some("�")
            {
                text.replace_range(start..start + 3, value);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const SQUARE: &str =
        "10 10 m 20 10 l 20 20 l 10 20 l 10 10 l 12 12 m 13 12 l 15 12 l 14 15 l f*";
    #[test]
    fn whole_runs_and_measured_shape_must_agree() {
        let group = format!("/Span << /MCID 2 >> BDC {SQUARE} EMC");
        let mut text = "�".to_owned();
        for (input, expected) in [
            (format!("BT <ffff> Tj ET {group}"), "◪"),
            (format!("BT <ffff> Tj ET {SQUARE}"), "�"),
            (format!("BT <ffffffff> Tj ET {group}"), "�"),
            (
                format!("BT <ffff> Tj ET {}", group.replace("20 20 l", "21 20 l")),
                "�",
            ),
            (
                format!(
                    "BT <ffff> Tj ET {}",
                    group.replace(" EMC", &format!(" {SQUARE} EMC"))
                ),
                "�",
            ),
        ] {
            text.clear();
            text.push('�');
            recover(input.as_bytes(), &[0], &mut text, None).unwrap();
            assert_eq!(text, expected);
        }
    }
    #[test]
    fn center_line_needs_the_complete_path_and_preserves_offsets() {
        let mut input = String::from("BT <ffff> Tj ET ");
        for segment in b"mcclcclllccccccclccccccclllll" {
            input.push_str(match segment {
                b'm' => "0 0 m ",
                b'l' => "1 1 l ",
                _ => "0 0 1 1 2 2 c ",
            });
        }
        let mut text = "A�B".to_owned();
        recover(format!("{input}l f*").as_bytes(), &[1], &mut text, None).unwrap();
        assert_eq!(text, "A�B");
        recover(format!("{input}f*").as_bytes(), &[1], &mut text, None).unwrap();
        assert_eq!(text, "A℄B");
        assert_eq!(text.find('B'), Some(4));
    }

    #[test]
    fn excess_markers_disable_recovery() {
        let mut run = Run::default();
        assert!(run.add_text(&[0xff; MAX_RUN * 2]));
        assert!(!run.add_text(&[0xff; 2]));
    }
}
