//! Native tests of the browser font fallback on shaped lines without the glyphs.

mod canvas_fallback {
    //! Stands in for the emoji and CJK rules, whose Unicode tables only the Web build links.
    pub(super) struct Fallback {
        pub(super) is_emoji: bool,
        pub(super) emoji_presentation: bool,
    }

    pub(super) fn classify_canvas_fallback(grapheme: &str) -> Option<Fallback> {
        super::script_fallback::draws_alone(grapheme).then_some(Fallback {
            is_emoji: false,
            emoji_presentation: false,
        })
    }
}
#[path = "web/run_replacements.rs"]
mod run_replacements;
#[path = "web/script_fallback.rs"]
mod script_fallback;

use crate::{
    CaretAffinity, FontId, FontRun, GlyphId, LineLayout, Pixels, ShapedGlyph, ShapedRun, point, px,
};
use run_replacements::{Replacement, apply_replacements, collect_candidates};
use unicode_segmentation::UnicodeSegmentation;

const TEXT_FONT: FontId = FontId(1);
const BOLD_FONT: FontId = FontId(2);
const CANVAS_FONT: FontId = FontId(9);
const BOX_WIDTH: f32 = 6.0;
const CANVAS_WIDTH: f32 = 20.0;

/// A line on which every character is a missing glyph.
fn missing_line(text: &str) -> LineLayout {
    let glyphs: Vec<_> = text
        .char_indices()
        .enumerate()
        .map(|(position, (index, _))| ShapedGlyph {
            id: GlyphId(0),
            position: point(px(position as f32 * BOX_WIDTH), px(0.0)),
            index,
            is_emoji: false,
        })
        .collect();
    LineLayout {
        font_size: px(16.0),
        width: px(glyphs.len() as f32 * BOX_WIDTH),
        ascent: px(12.0),
        descent: px(4.0),
        len: text.len(),
        runs: vec![ShapedRun {
            font_id: TEXT_FONT,
            glyphs,
            bidi_level: 0,
        }],
        ..LineLayout::default()
    }
}

fn units<'a>(text: &'a str, runs: &[FontRun]) -> Vec<&'a str> {
    collect_candidates(text, runs, &missing_line(text))
        .into_iter()
        .map(|candidate| {
            let glyphs = candidate.glyphs.expect("glyphs of the candidate");
            assert!(glyphs.contiguous && glyphs.missing, "{text}");
            &text[candidate.source]
        })
        .collect()
}

fn one_run(text: &str) -> [FontRun; 1] {
    [FontRun {
        len: text.len(),
        font_id: TEXT_FONT,
    }]
}

/// Replaces each candidate of `text` with one glyph of `CANVAS_WIDTH`.
fn replaced_line(text: &str) -> LineLayout {
    let mut layout = missing_line(text);
    let replacements = collect_candidates(text, &one_run(text), &layout)
        .into_iter()
        .map(|candidate| {
            let glyphs = candidate.glyphs.expect("glyphs of the candidate");
            Replacement {
                glyph_range: glyphs.range,
                font_id: CANVAS_FONT,
                glyph: ShapedGlyph {
                    id: GlyphId(7),
                    position: glyphs.position,
                    index: candidate.source.start,
                    is_emoji: false,
                },
                width_delta: px(CANVAS_WIDTH) - (glyphs.end_x - glyphs.position.x),
            }
        })
        .collect();
    apply_replacements(&mut layout, replacements);
    layout
}

#[test]
fn missing_text_splits_into_units_that_draw_alone() {
    for (text, expected) in [
        // One grapheme for each unit.
        ("हिन्दी।", &["हि", "न्दी", "।"][..]),
        ("ক্ষেত্র", &["ক্ষে", "ত্র"]),
        ("ગુજરાતી", &["ગુ", "જ", "રા", "તી"]),
        ("ରାଷ୍ଟ୍ର", &["ରା", "ଷ୍ଟ୍ର"]),
        ("క్షేత్రం", &["క్షే", "త్రం"]),
        ("ക്ഷേത്രം", &["ക്ഷേ", "ത്രം"]),
        ("ที่นี่", &["ที่", "นี่"]),
        ("ນ້ຳ", &["ນ້ຳ"]),
        ("ខ្មែរ", &["ខ្មែ", "រ"]),
        ("སྐད", &["སྐ", "ད"]),
        ("ენა", &["ე", "ნ", "ა"]),
        ("ᲔᲜᲐ", &["Ე", "Ნ", "Ა"]),
        ("Հայ", &["Հ", "ա", "յ"]),
        ("ቋንቋ", &["ቋ", "ን", "ቋ"]),
        // Conjuncts that Unicode splits after the virama.
        ("ಕನ್ನಡ", &["ಕ", "ನ್ನ", "ಡ"]),
        ("ರಾಷ್ಟ್ರ", &["ರಾ", "ಷ್ಟ್ರ"]),
        ("অ্যাপ", &["অ্যা", "প"]),
        ("ব্যাংক", &["ব্যাং", "ক"]),
        ("എൻ്റെ", &["എ", "ൻ്റെ"]),
        ("ਪ੍ਰੇਮ", &["ਪ੍ਰੇ", "ਮ"]),
        ("க்ஷே", &["க்ஷே"]),
        ("ஸ்ரீ", &["ஸ்ரீ"]),
        ("ශ්\u{200d}රී", &["ශ්\u{200d}රී"]),
        ("ස\u{200d}්ස", &["ස\u{200d}්ස"]),
        // RA with a virama is a sign on the independent vowel or KHANDA TA after it.
        ("नैर्ऋत्य", &["नै", "र्ऋ", "त्य"]),
        ("र्ऄ", &["र्ऄ"]),
        ("र्अ", &["र्अ"]),
        ("र्औ", &["र्औ"]),
        ("र्ॠ", &["र्ॠ"]),
        ("र्ॷ", &["र्ॷ"]),
        ("र्ॲ", &["र्ॲ"]),
        ("নৈর্ঋত", &["নৈ", "র্ঋ", "ত"]),
        ("ভর্ৎসনা", &["ভ", "র্ৎ", "স", "না"]),
        ("ভৰ্ৎসনা", &["ভ", "ৰ্ৎ", "স", "না"]),
        ("નૈર્ઋત્ય", &["નૈ", "ર્ઋ", "ત્ય"]),
        ("ନୈର୍ଋତ", &["ନୈ", "ର୍ଋ", "ତ"]),
        ("ನೈರ್ಋತ್ಯ", &["ನೈ", "ರ್ಋ", "ತ್ಯ"]),
        // A virama that shows as a sign joins nothing.
        ("பக்கம்", &["ப", "க்", "க", "ம்"]),
        ("අම්මා", &["අ", "ම්", "මා"]),
        ("ನ್\u{200c}ನ", &["ನ್\u{200c}", "ನ"]),
        ("क्ऋ", &["क्", "ऋ"]),
        ("ऱ्ऋ", &["ऱ्", "ऋ"]),
        ("ক্ঋ", &["ক্", "ঋ"]),
        ("ত্ৎ", &["ত্", "ৎ"]),
        ("ક્ઋ", &["ક્", "ઋ"]),
        ("କ୍ଋ", &["କ୍", "ଋ"]),
        ("ಕ್ಋ", &["ಕ್", "ಋ"]),
        ("ਰ੍ਅ", &["ਰ੍", "ਅ"]),
        // Scripts that a glyph for each grapheme draws wrong.
        ("မြန်မာ", &[]),
        ("العربية", &[]),
        ("עברית", &[]),
        ("ܣܘܪܝܝܐ", &[]),
        ("ᠮᠣᠩᠭᠣᠯ", &[]),
        ("ߒߞߏ", &[]),
        ("ދިވެހި", &[]),
        ("Latin", &[]),
    ] {
        assert_eq!(units(text, &one_run(text)), expected, "{text}");
    }
}

#[test]
fn a_font_change_inside_a_conjunct_keeps_two_units() {
    let text = "ನ್ನ";
    let split = "ನ್".len();
    let runs = |second| {
        [
            FontRun {
                len: split,
                font_id: TEXT_FONT,
            },
            FontRun {
                len: text.len() - split,
                font_id: second,
            },
        ]
    };
    assert_eq!(units(text, &runs(BOLD_FONT)), ["ನ್", "ನ"]);
    assert_eq!(units(text, &runs(TEXT_FONT)), ["ನ್ನ"]);
}

#[test]
fn caret_hits_and_selection_of_replaced_text_stay_on_grapheme_boundaries() {
    for (text, unit_count) in [("हिन्दी", 2), ("க்ஷேமம்", 3), ("ಕನ್ನಡ", 3)]
    {
        let layout = replaced_line(text);
        let width = px(unit_count as f32 * CANVAS_WIDTH);
        assert_eq!(layout.width, width, "{text}");
        let boundaries: Vec<usize> = text
            .grapheme_indices(true)
            .map(|(index, _)| index)
            .chain([text.len()])
            .collect();

        // Left and Right move by grapheme. Their caret never goes back and never leaves the line.
        for affinity in [CaretAffinity::Downstream, CaretAffinity::Upstream] {
            let carets: Vec<Pixels> = boundaries
                .iter()
                .map(|&index| layout.caret_x_for_index(index, affinity))
                .collect();
            assert!(carets.is_sorted(), "{text}: {carets:?}");
            assert_eq!(
                (carets[0], carets[carets.len() - 1]),
                (px(0.0), width),
                "{text}"
            );
        }

        for step in -1..=(unit_count * CANVAS_WIDTH as i32 + 1) {
            let (index, _) = layout.index_for_x(px(step as f32));
            assert!(boundaries.contains(&index), "{text}: {step} hits {index}");
        }

        // Backspace takes the grapheme before the caret, so each such range has a visible box.
        for range in boundaries.windows(2) {
            let rects = layout.selection_rects_for_range(range[0]..range[1]);
            assert_eq!(rects.len(), 1, "{text}: {range:?}");
            assert_eq!(rects[0].size.width, px(CANVAS_WIDTH), "{text}: {range:?}");
            assert!(rects[0].right() <= width, "{text}: {range:?}");
        }
    }
}
