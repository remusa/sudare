//! Design-token guardrail (Phase 6 of docs/plans/spaceman-ui.md).
//!
//! Outside `src/ui/` (where the rails live), code must not invent sizes:
//! no `TextStyle::new(`, no `.k.ty.` kit type reads, no positive `.min_h`
//! literals, no radius literals at 3 pt or more beyond the two documented
//! exceptions in `main.rs` (the 18 pt accent dot at radius 9 and the
//! arrangement box at radius 3), and spacing calls (`.gap(`, `.px(`, …) may
//! only use the design system's scale: 0, 1, 2, 4, 6, 8, 12, 16, 20, 24, 32,
//! 40, 48. The ceilings fail the build when a new offence appears; lowering
//! them is the point of the exercise.

const ALLOWED_SPACING: [f32; 13] = [
    0.0, 1.0, 2.0, 4.0, 6.0, 8.0, 12.0, 16.0, 20.0, 24.0, 32.0, 40.0, 48.0,
];
/// Accent dot radius + arrangement box radius (see above).
const RADIUS_CEILING: usize = 2;
const SPACING_CALLS: [&str; 9] = [
    ".gap(", ".px(", ".py(", ".mx(", ".my(", ".pt(", ".pb(", ".pl(", ".pr(",
];

fn number_after(line: &str, start: usize) -> Option<f32> {
    let rest = &line[start..];
    let mut end = 0;
    for c in rest.chars() {
        if c.is_ascii_digit() || c == '.' {
            end += c.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 {
        None
    } else {
        rest[..end].parse().ok()
    }
}

#[test]
fn design_tokens_stay_on_scale() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let (mut radius, mut text_style, mut kit_ty, mut min_h, mut spacing) = (0, 0, 0, 0, 0);
    let mut files = 0;
    let mut stack = vec![root];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("read src").flatten() {
            let path = entry.path();
            if path.is_dir() {
                let in_ui = path.file_name().is_some_and(|n| n == "ui");
                if !in_ui {
                    stack.push(path);
                }
                continue;
            }
            if path.extension().is_none_or(|e| e != "rs") || path.ends_with("design_tokens.rs") {
                continue;
            }
            files += 1;
            let text = std::fs::read_to_string(&path).expect("read source file");
            for line in text.lines() {
                if line.trim_start().starts_with("//") {
                    continue;
                }
                text_style += line.matches("TextStyle::new(").count();
                kit_ty += line.matches(".k.ty.").count();
                let mut at = 0;
                while let Some(i) = line[at..].find(".radius(") {
                    let i = at + i + ".radius(".len();
                    if let Some(v) = number_after(line, i)
                        && v >= 3.0
                    {
                        radius += 1;
                    }
                    at = i;
                }
                let mut at = 0;
                while let Some(i) = line[at..].find(".min_h(") {
                    let i = at + i + ".min_h(".len();
                    if let Some(v) = number_after(line, i)
                        && v > 0.0
                    {
                        min_h += 1;
                    }
                    at = i;
                }
                for pat in SPACING_CALLS {
                    let mut at = 0;
                    while let Some(i) = line[at..].find(pat) {
                        let i = at + i + pat.len();
                        if let Some(v) = number_after(line, i)
                            && !ALLOWED_SPACING.contains(&v)
                        {
                            spacing += 1;
                        }
                        at = i;
                    }
                }
            }
        }
    }
    assert!(files >= 8, "expected to scan the app sources, scanned {files}");
    assert_eq!(text_style, 0, "TextStyle::new( outside src/ui/");
    assert_eq!(kit_ty, 0, ".k.ty. outside src/ui/ — use Paint roles");
    assert_eq!(min_h, 0, "positive .min_h( literals outside src/ui/ — use row_frame");
    assert!(
        radius <= RADIUS_CEILING,
        "radius literals {radius} over ceiling {RADIUS_CEILING} (accent dot + arrangement box)"
    );
    assert_eq!(spacing, 0, "off-scale spacing literals outside src/ui/");
}
