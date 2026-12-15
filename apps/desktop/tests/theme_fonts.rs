use anvil_desktop::app::{CONTENT_MAX_WIDTH, DEFAULT_WINDOW_SIZE};
use anvil_desktop::theme::{self, AnvilKit, OPENMONO_OFL_LICENSE};
use anvil_desktop::{AppState, app, app_spec, scenes};
use rune::text::{decode_woff2, is_woff2};
use rune::{App, AppSpec, Color, Env, Key, KeyEvent, Mods, Runtime};

fn press_key(rt: &mut Runtime<AppState>, key: Key) {
    rt.key(KeyEvent {
        key: key.clone(),
        mods: Mods::default(),
    });
    rt.key_up(KeyEvent {
        key,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
}

fn find_by_key(rt: &Runtime<AppState>, key: &str) -> rune::ElementInfo {
    rt.elements()
        .into_iter()
        .find(|el| el.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("expected element with key '{key}'"))
}

fn colors_close(a: Color, b: Color) -> bool {
    (a.r - b.r).abs() < 1e-4
        && (a.g - b.g).abs() < 1e-4
        && (a.b - b.b).abs() < 1e-4
        && (a.a - b.a).abs() < 1e-4
}

#[test]
fn decode_each_bundled_openmono_face_and_license() {
    assert!(
        OPENMONO_OFL_LICENSE.contains("SIL OPEN FONT LICENSE Version 1.1"),
        "bundled license text must carry SIL OFL 1.1"
    );

    for face in theme::OPENMONO_FACES {
        assert!(
            is_woff2(face.bytes),
            "{} must be embedded as WOFF2",
            face.name
        );
        let decoded = decode_woff2(face.bytes)
            .unwrap_or_else(|err| panic!("failed to decode {}: {err:?}", face.name));
        assert!(
            decoded.len() > 1024,
            "{} decoded SFNT payload unexpectedly small ({} bytes)",
            face.name,
            decoded.len()
        );
        let sfnt_tag = &decoded[..4];
        assert!(
            sfnt_tag == [0x00, 0x01, 0x00, 0x00] || sfnt_tag == b"OTTO" || sfnt_tag == b"true",
            "{} decoded payload must start with an SFNT signature, got {sfnt_tag:?}",
            face.name
        );
    }

    // Check the production registration against the individual expected assets rather than the
    // registration descriptor list, so omitting any face from app_spec() cannot hide behind it.
    let spec = app_spec();
    for (name, expected) in [
        ("OpenMono-Regular", theme::OPENMONO_REGULAR_WOFF2),
        ("OpenMono-Bold", theme::OPENMONO_BOLD_WOFF2),
        ("OpenMono-Italic", theme::OPENMONO_ITALIC_WOFF2),
    ] {
        assert!(
            spec.fonts.contains(&expected),
            "app_spec().fonts must include the real bundled {name} asset bytes"
        );
    }
}

#[test]
fn distinct_foreground_and_background_tokens_in_both_modes() {
    let light_tokens = AnvilKit::tokens(false);
    let dark_tokens = AnvilKit::tokens(true);
    let light = AnvilKit::kit(false);
    let dark = AnvilKit::kit(true);

    assert_eq!(
        light_tokens.background,
        rune::color::hex("#ffffff").unwrap()
    );
    assert_eq!(
        light_tokens.foreground,
        rune::color::hex("#171717").unwrap()
    );
    assert_eq!(dark_tokens.background, rune::color::hex("#000000").unwrap());
    assert_eq!(dark_tokens.foreground, rune::color::hex("#ededed").unwrap());

    assert!(!colors_close(light.c.page, dark.c.page));
    assert!(!colors_close(light.c.bg_base, dark.c.bg_base));
    assert!(!colors_close(light.c.bg_deep, dark.c.bg_deep));
    assert!(!colors_close(light.c.text_base, dark.c.text_base));
    assert!(!colors_close(light.c.border_base, dark.c.border_base));
    assert!(!colors_close(light.c.border_focus, dark.c.border_focus));

    assert!(!colors_close(light.c.page, light.c.text_base));
    assert!(!colors_close(light.c.bg_base, light.c.text_base));
    assert!(!colors_close(dark.c.page, dark.c.text_base));
    assert!(!colors_close(dark.c.bg_base, dark.c.text_base));

    let mut rt_light = app().headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    scenes::empty(&mut rt_light.state);
    rt_light.frame(0.0);

    let mut rt_dark = app().headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(true, 1.0));
    scenes::theme_dark(&mut rt_dark.state);
    rt_dark.frame(0.0);

    let light_shell = find_by_key(&rt_light, "shell");
    let dark_shell = find_by_key(&rt_dark, "shell");
    assert!(colors_close(light_shell.fill, light.c.page));
    assert!(colors_close(dark_shell.fill, dark.c.page));
    assert!(!colors_close(light_shell.fill, dark_shell.fill));

    let light_card = find_by_key(&rt_light, "content-region");
    let dark_card = find_by_key(&rt_dark, "content-region");
    assert!(colors_close(light_card.fill, light.c.bg_base));
    assert!(colors_close(dark_card.fill, dark.c.bg_base));
    assert!(!colors_close(light_card.fill, dark_card.fill));

    let light_title = find_by_key(&rt_light, "shell-title");
    let dark_title = find_by_key(&rt_dark, "shell-title");
    let light_fg = light_title.text_color.expect("light title color");
    let dark_fg = dark_title.text_color.expect("dark title color");
    assert!(colors_close(light_fg, light.c.text_base));
    assert!(colors_close(dark_fg, dark.c.text_base));
    assert!(!colors_close(light_fg, dark_fg));
}

#[test]
fn missing_or_corrupt_faces_fall_back_through_app_spec() {
    // 1. Corrupt/empty custom font payloads passed through AppSpec::fonts still boot cleanly
    //    and fall back to system monospace and sans families.
    let corrupt_spec = AppSpec {
        fonts: &[b"corrupt-woff2-payload", b""],
        ..app_spec()
    };
    let mut rt_corrupt = App::new(corrupt_spec)
        .tab_visits_controls(true)
        .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt_corrupt.frame(0.0);

    for key in [
        "code-sample-regular",
        "code-sample-bold",
        "code-sample-italic",
    ] {
        let el = find_by_key(&rt_corrupt, key);
        let style = el
            .text_style
            .unwrap_or_else(|| panic!("{key} must carry resolved text style"));
        let fam = style
            .family
            .unwrap_or_else(|| panic!("{key} must resolve a fallback mono family"));
        assert_ne!(
            fam, "OpenMono",
            "corrupt font bytes must not register OpenMono; resolved {fam}"
        );
        assert!(el.rect[2] > 0.0 && el.rect[3] > 0.0);
    }
    let sans_fallback = find_by_key(&rt_corrupt, "non-ascii-sample");
    assert!(sans_fallback.text_style.and_then(|s| s.family).is_some());
    assert!(sans_fallback.rect[2] > 0.0 && sans_fallback.rect[3] > 0.0);

    // 2. Leading missing family names in AppSpec::families fall back through the CSS stack
    //    without breaking layout when bundled fonts are absent.
    let missing_stack_spec = AppSpec {
        fonts: &[],
        families: (
            "MissingAnvilSansFace, Segoe UI, system-ui, sans-serif",
            "MissingAnvilMonoFace, ui-monospace, Consolas, monospace",
        ),
        ..app_spec()
    };
    let mut rt_missing = App::new(missing_stack_spec)
        .tab_visits_controls(true)
        .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt_missing.frame(0.0);

    let title_family = find_by_key(&rt_missing, "shell-title")
        .text_style
        .and_then(|s| s.family)
        .expect("missing sans lead must resolve to fallback family");
    assert_ne!(title_family, "MissingAnvilSansFace");
    let code_family = find_by_key(&rt_missing, "code-sample-regular")
        .text_style
        .and_then(|s| s.family)
        .expect("missing mono lead must resolve to fallback family");
    assert_ne!(code_family, "MissingAnvilMonoFace");
}

#[test]
fn truncated_woff2_signature_is_rejected_and_falls_back_through_app_spec() {
    static TRUNCATED_WOFF2: &[u8] = &[
        0x77, 0x4f, 0x46, 0x32, 0x00, 0x01, 0x00, 0x00, 0x00, 0x03, 0x41, 0x14, 0x00, 0x0e, 0x00,
        0x00, 0x00, 0x12, 0x22, 0x8c, 0x00, 0x03, 0x40, 0xb8, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x1a, 0x8b, 0x28, 0x1b, 0x83, 0xd1, 0x50, 0x1c, 0x81, 0xf4, 0x06, 0x06,
        0x60, 0x00, 0xa4, 0x10,
    ];
    static TRUNCATED_FONTS: &[&[u8]] = &[TRUNCATED_WOFF2];

    assert_eq!(
        TRUNCATED_WOFF2,
        &theme::OPENMONO_REGULAR_WOFF2[..64],
        "truncated payload must be the real OpenMono-Regular WOFF2 prefix"
    );
    assert_eq!(
        &TRUNCATED_WOFF2[..4],
        b"wOF2",
        "truncated payload must begin with the real WOFF2 signature"
    );
    assert!(
        is_woff2(TRUNCATED_WOFF2),
        "Rune must recognize the truncated payload as WOFF2"
    );
    assert!(
        !is_woff2(b"corrupt-woff2-payload"),
        "arbitrary invalid bytes must not be mistaken for WOFF2"
    );
    assert!(
        decode_woff2(TRUNCATED_WOFF2).is_err(),
        "Rune's WOFF2 decoder must reject the truncated payload rather than bypass it"
    );

    let spec = AppSpec {
        fonts: TRUNCATED_FONTS,
        ..app_spec()
    };
    let mut rt = App::new(spec)
        .tab_visits_controls(true)
        .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);

    let code_card = find_by_key(&rt, "code-sample-card");
    assert!(
        code_card.rect[2] > 0.0
            && code_card.rect[2] <= CONTENT_MAX_WIDTH
            && code_card.rect[3] > 0.0,
        "truncated WOFF2 fallback code card must have usable layout, got {:?}",
        code_card.rect
    );
    for key in [
        "code-sample-regular",
        "code-sample-bold",
        "code-sample-italic",
    ] {
        let el = find_by_key(&rt, key);
        let style = el
            .text_style
            .unwrap_or_else(|| panic!("{key} must carry resolved text style"));
        let fam = style
            .family
            .unwrap_or_else(|| panic!("{key} must resolve a fallback mono family"));
        assert_ne!(
            fam, "OpenMono",
            "truncated WOFF2 payload must not register OpenMono; resolved {fam}"
        );
        assert!(
            el.rect[2] > 0.0 && el.rect[3] > 0.0,
            "{key} fallback layout must be usable, got rect {:?}",
            el.rect
        );
    }
    let sans = find_by_key(&rt, "non-ascii-sample");
    assert!(
        sans.text_style.and_then(|s| s.family).is_some(),
        "non-ASCII sample must resolve a fallback sans family"
    );
    assert!(
        sans.rect[2] > 0.0 && sans.rect[3] > 0.0,
        "non-ASCII fallback layout must be usable, got rect {:?}",
        sans.rect
    );
    assert!(
        rt.overflow_warnings().is_empty(),
        "truncated WOFF2 fallback layout must not overflow: {:?}",
        rt.overflow_warnings()
    );
}

#[test]
fn code_non_ascii_and_focus_at_two_display_scales() {
    for scale in [1.0_f32, 2.0_f32] {
        let mut rt = app().headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, scale));
        rt.frame(0.0);

        let code_card = rt
            .find_by_role("region", "Code sample")
            .expect("labeled code sample landmark");
        assert_eq!(code_card.key.as_deref(), Some("code-sample-card"));
        assert!(
            code_card.rect[2] > 0.0 && code_card.rect[2] <= CONTENT_MAX_WIDTH,
            "code card width {} must stay bounded at scale {scale}",
            code_card.rect[2]
        );

        let reg = find_by_key(&rt, "code-sample-regular");
        let reg_style = reg.text_style.expect("regular code text style");
        assert_eq!(reg_style.family.as_deref(), Some("OpenMono"));
        assert!((reg_style.weight - 400.0).abs() < 1.0);
        assert!(!reg_style.italic);
        assert!(reg.rect[2] > 0.0 && reg.rect[3] > 0.0);

        let bold = find_by_key(&rt, "code-sample-bold");
        let bold_style = bold.text_style.expect("bold code text style");
        assert_eq!(bold_style.family.as_deref(), Some("OpenMono"));
        assert!((bold_style.weight - 700.0).abs() < 1.0);
        assert!(!bold_style.italic);
        assert!(bold.rect[2] > 0.0 && bold.rect[3] > 0.0);

        let italic = find_by_key(&rt, "code-sample-italic");
        let italic_style = italic.text_style.expect("italic code text style");
        assert_eq!(italic_style.family.as_deref(), Some("OpenMono"));
        assert!((italic_style.weight - 400.0).abs() < 1.0);
        assert!(italic_style.italic);
        assert!(italic.rect[2] > 0.0 && italic.rect[3] > 0.0);

        let non_ascii = find_by_key(&rt, "non-ascii-sample");
        let non_ascii_text = non_ascii.text.as_deref().unwrap_or_default();
        assert!(non_ascii_text.contains("café"));
        assert!(non_ascii_text.contains("λx"));
        assert!(non_ascii_text.contains("日本語"));
        assert!(non_ascii_text.contains('✓'));
        let non_ascii_style = non_ascii.text_style.expect("non-ASCII sans style");
        assert!(
            non_ascii_style.family.is_some(),
            "non-ASCII sample must resolve a sans family at scale {scale}"
        );
        assert!(non_ascii.rect[2] > 0.0 && non_ascii.rect[3] > 0.0);

        assert!(
            rt.overflow_warnings().is_empty(),
            "unexpected overflow warnings at scale {scale}: {:?}",
            rt.overflow_warnings()
        );

        // First Tab focuses shell-action; second Tab moves keyboard focus to theme-toggle.
        press_key(&mut rt, Key::Tab);
        press_key(&mut rt, Key::Tab);
        let toggle = find_by_key(&rt, "theme-toggle");
        assert!(
            toggle.focused && toggle.focus_visible,
            "second Tab must give visible keyboard focus to theme-toggle at scale {scale}"
        );

        assert!(!rt.state.dark);
        press_key(&mut rt, Key::Enter);
        assert!(
            rt.state.dark,
            "Enter on focused theme-toggle must switch to dark mode at scale {scale}"
        );
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        let dark_shell_fill = find_by_key(&rt, "shell").fill;
        let expected_dark_page = AnvilKit::kit(true).c.page;
        assert!(
            colors_close(dark_shell_fill, expected_dark_page),
            "expected dark shell fill {expected_dark_page:?}, got {dark_shell_fill:?} at scale {scale}"
        );

        press_key(&mut rt, Key::Text(" ".into()));
        assert!(
            !rt.state.dark,
            "Space on focused theme-toggle must reversibly restore light mode at scale {scale}"
        );
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        let light_shell_fill = find_by_key(&rt, "shell").fill;
        let expected_light_page = AnvilKit::kit(false).c.page;
        assert!(
            colors_close(light_shell_fill, expected_light_page),
            "expected light shell fill {expected_light_page:?}, got {light_shell_fill:?} at scale {scale}"
        );
    }
}

#[test]
fn theme_dark_scene_is_registered_and_deterministic() {
    let spec = app_spec();
    let (_, apply_dark) = spec
        .scenes
        .iter()
        .find(|(name, _)| *name == "theme-dark")
        .copied()
        .expect("theme-dark scene must be registered");

    let mut preview_state = AppState::default();
    apply_dark(&mut preview_state);
    assert!(preview_state.dark);
    assert_eq!(preview_state.activations, 0);

    let run_dark = || {
        let mut rt = app().headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(true, 1.0));
        scenes::theme_dark(&mut rt.state);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        (rt.a11y_json(), rt.accessibility_json())
    };

    let (a11y_a, acc_a) = run_dark();
    let (a11y_b, acc_b) = run_dark();
    assert_eq!(a11y_a, a11y_b);
    assert_eq!(acc_a, acc_b);
    assert!(a11y_a.contains("Toggle dark theme"));
    assert!(a11y_a.contains("Theme: Dark"));
    assert!(a11y_a.contains("Code sample"));
}
