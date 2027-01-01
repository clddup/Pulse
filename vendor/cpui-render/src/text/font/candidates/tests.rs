//! Tests of the CJK language: the user's languages pick glyph forms, the app's takes precedence.

use super::*;

#[cfg(target_os = "macos")]
thread_local! {
    pub(super) static LANGUAGE_LOOKUPS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

#[cfg(target_os = "macos")]
#[test]
fn language_discovery_waits_for_a_regional_fallback_and_is_shared_across_weights() {
    use crate::text::font::Fonts;
    use crate::{FontKind, FontSet, FontSpec, FontWeight};

    let latin = FontSpec::Bytes(include_bytes!(
        "../../../../../../assets/fonts/Inter-Regular.ttf"
    ));
    let mut set = FontSet {
        mono: vec![latin.clone()],
        ui: vec![latin],
        ..FontSet::default()
    };
    set.weights.mono = FontWeight(500);
    // An app in a language without Han characters leaves their forms to the user's.
    for (language, lookups) in [(None, 1), (Some("fr"), 1), (Some("ja"), 0)] {
        set.cjk_language = language.map(String::from);
        LANGUAGE_LOOKUPS.set(0);
        let mut fonts = Fonts::load(&set).unwrap();
        assert_ne!(fonts.resolve(FontKind::Ui, false, 'A').1, 0);
        assert_eq!(LANGUAGE_LOOKUPS.get(), 0);
        for kind in [FontKind::Ui, FontKind::Mono] {
            assert_ne!(fonts.resolve(kind, false, '骨').1, 0);
            assert_eq!(LANGUAGE_LOOKUPS.get(), lookups, "{language:?}");
        }
    }
}

#[test]
fn chinese_japanese_and_korean_locales_pick_their_own_glyph_forms() {
    for (locale, language) in [
        ("zh_TW.UTF-8", "zh-tw"),
        ("zh_HK.UTF-8", "zh-hk"),
        ("zh_CN.UTF-8", "zh-cn"),
        ("ja_JP.UTF-8", "ja-jp"),
        ("ko_KR.UTF-8", "ko-kr"),
        ("zh", "zh-cn"),
        ("en_US.UTF-8", "zh-cn"),
        ("C", "zh-cn"),
        ("", "zh-cn"),
    ] {
        assert_eq!(cjk_language_of(locale), language, "{locale}");
    }
}

#[test]
fn the_app_language_overrides_the_system_language_for_cjk_glyphs() {
    assert_eq!(cjk_language(Some("zh-tw")), "zh-tw");
}

#[test]
fn han_forms_follow_the_first_language_written_with_han_characters() {
    for (tag, han) in [
        ("ja_JP.UTF-8", Some(Han::Japanese)),
        ("ko", Some(Han::Korean)),
        ("zh-CN", Some(Han::Simplified)),
        ("zh-Hans-HK", Some(Han::Simplified)),
        ("zh-TW", Some(Han::Traditional)),
        ("zh-Hant-CN", Some(Han::Traditional)),
        ("zh-Hant-HK", Some(Han::HongKong)),
        ("yue-MO", Some(Han::HongKong)),
        ("en-US", None),
    ] {
        assert_eq!(Han::of(tag), han, "{tag}");
    }
    let user = ["en-US", "ja-JP", "zh-CN"].map(String::from);
    assert_eq!(Han::preferred(user), Han::Japanese);
    assert_eq!(Han::preferred(["fr".into()]), Han::Simplified);
}

#[test]
fn every_platform_puts_the_japanese_font_ahead_and_keeps_emoji_in_place() {
    let first = |found: &Candidates| found.fallbacks[0].all().remove(0);
    for (defaults, name) in [
        (
            windows::defaults as fn(Option<Han>) -> Candidates,
            "YuGothM.ttc",
        ),
        (apple::defaults, "W4.ttc"),
    ] {
        let plain = defaults(Some(Han::Simplified));
        let japanese = defaults(Some(Han::Japanese));
        let deferred = defaults(None);
        let emoji = |found: &Candidates| found.fallbacks[found.emoji].all();
        assert_eq!(emoji(&japanese), emoji(&plain), "{name}");
        assert_eq!(emoji(&deferred), emoji(&plain), "{name}");
        assert!(first(&japanese).path.to_string_lossy().ends_with(name));
    }
    let android = first(&android::defaults(Some(Han::Japanese)));
    assert_eq!(android.postscript.as_deref(), Some("NotoSansCJKjp-Regular"));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_late_language_choice_preserves_the_original_fallback_at_each_weight() {
    use crate::text::font::{Fonts, built_in};
    use crate::text::test_font::font_covering;
    use crate::{FontKind, FontSet, FontWeight};

    fn face(c: char) -> FontFile {
        built_in(font_covering("Only", "Regular", 400, false, &[c]).leak())
    }
    let mut set = FontSet::default();
    set.weights.mono = FontWeight(500);
    let mut fonts = Fonts::load(&set).unwrap();
    let original = face('\u{e123}');
    fonts.fallbacks[0] = Choices::files(vec![original.clone()]);
    fonts.han = Some(HanFonts(|_| vec![face('\u{e124}')]));
    // Exhaust the slot numbers before the first regional lookup.
    for shift in 0..256 {
        fonts.slot_for(&original, shift);
    }
    for kind in [FontKind::Ui, FontKind::Mono] {
        for c in ['\u{e123}', '\u{e124}'] {
            assert_ne!(fonts.resolve(kind, false, c).1, 0, "{kind:?} {c:?}");
        }
    }
}
