use super::*;
use crate::theme::{Mode, Theme};
use ferripost_core::Language;
use gpui::TestAppContext;

fn env() -> ReaderEnv {
    ReaderEnv::new(Theme::Ferripost, Mode::Light, Language::En)
}

#[test]
fn avatar_hue_is_stable_and_from_the_calm_set() {
    assert_eq!(
        avatar_hue("anna@example.com"),
        avatar_hue("anna@example.com")
    );
    // Case does not change the hue (the key is lowercased first).
    assert_eq!(
        avatar_hue("Anna@Example.com"),
        avatar_hue("anna@example.com")
    );
    for key in ["a@example.com", "b@example.com", "?", "𝄞"] {
        assert!(AVATAR_HUES.contains(&avatar_hue(key)));
    }
    // Matches the renderer's hash for known inputs (computed with the
    // same UTF-16 code-unit walk: hash * 31 + unit, wrapping at 32 bits).
    assert_eq!(avatar_hue("max@example.com"), 236);
    assert_eq!(avatar_hue("anna@example.com"), 184);
}

#[test]
fn avatar_initial_skips_symbols_and_uppercases() {
    assert_eq!(avatar_initial("Anna"), "A");
    assert_eq!(avatar_initial("\"Quoted\""), "Q");
    assert_eq!(avatar_initial("  "), "?");
    assert_eq!(avatar_initial(""), "?");
    assert_eq!(avatar_initial("123"), "1");
}

#[test]
fn recipient_line_summarizes_with_plus_n() {
    let list = vec![
        Recipient::named("Anna", "anna@example.com"),
        Recipient::new("ben@example.com"),
        Recipient::named("  ", "clara@example.com"),
        Recipient::new("dan@example.com"),
        Recipient::new("erin@example.com"),
    ];
    assert_eq!(
        recipient_line(&list),
        "Anna, ben@example.com, clara@example.com +2"
    );
    assert_eq!(recipient_line(&list[..2]), "Anna, ben@example.com");
    assert_eq!(recipient_line(&[]), "");
}

#[test]
fn avatar_saturation_depends_on_the_theme() {
    let paper = ReaderEnv::new(Theme::Paper, Mode::Light, Language::En);
    let ferripost = ReaderEnv::new(Theme::Ferripost, Mode::Dark, Language::En);
    assert_eq!(paper.avatar_saturation(), 0.26);
    assert_eq!(ferripost.avatar_saturation(), 0.52);
    let color = avatar_color(&ferripost, 212);
    assert!((color.s - 0.52).abs() < f32::EPSILON);
    assert!((color.l - 0.30).abs() < f32::EPSILON);
    // Guard the gpui hsla contract avatar_color relies on: hue is a 0..1
    // fraction, not degrees.
    let hsla: gpui::Hsla = gpui::hsla(212. / 360., 0.52, 0.30, 1.0);
    assert!(hsla.h > 0.5 && hsla.h < 0.6);
}

#[test]
fn encryption_status_covers_pgp_and_smime_verdicts() {
    let pgp = |encrypted, signature| EncryptionInfo {
        format: CryptoFormat::PgpMime,
        encrypted,
        decryption: DecryptionState::Ok,
        signature,
        signer_fingerprint: None,
        signer_address: Some("anna@example.com".to_owned()),
        pq: false,
    };
    assert_eq!(encryption_status(&pgp(false, SignatureState::None)), None);
    assert_eq!(
        encryption_status(&pgp(true, SignatureState::None)).map(|s| s.title),
        Some(StringKey::PgpEncrypted)
    );
    assert_eq!(
        encryption_status(&pgp(true, SignatureState::Valid)).map(|s| s.title),
        Some(StringKey::PgpEncryptedSigned)
    );
    assert_eq!(
        encryption_status(&pgp(false, SignatureState::Valid)).map(|s| s.title),
        Some(StringKey::PgpSigned)
    );
    assert_eq!(
        encryption_status(&pgp(false, SignatureState::UnknownKey)).map(|s| s.tone),
        Some(StatusTone::Info)
    );
    assert_eq!(
        encryption_status(&pgp(false, SignatureState::Invalid)).map(|s| s.tone),
        Some(StatusTone::Alert)
    );
    assert_eq!(
        encryption_status(&pgp(false, SignatureState::Mismatch)).map(|s| s.title),
        Some(StringKey::PgpMismatch)
    );
    let mut failed = pgp(true, SignatureState::None);
    failed.decryption = DecryptionState::Failed;
    assert_eq!(
        encryption_status(&failed).map(|s| s.title),
        Some(StringKey::PgpFailed)
    );
    let mut smime = pgp(false, SignatureState::UnknownKey);
    smime.format = CryptoFormat::Smime;
    assert_eq!(
        encryption_status(&smime).map(|s| s.title),
        Some(StringKey::SmimeUntrusted)
    );
    let mut smime_failed = pgp(true, SignatureState::None);
    smime_failed.format = CryptoFormat::Smime;
    smime_failed.decryption = DecryptionState::Failed;
    assert_eq!(
        encryption_status(&smime_failed).map(|s| s.title),
        Some(StringKey::SmimeEncrypted)
    );
}

#[test]
fn short_fingerprint_groups_the_last_16_digits() {
    assert_eq!(short_fingerprint(None), "");
    assert_eq!(
        short_fingerprint(Some("0123456789ABCDEF0123456789ABCDEF")),
        "0123 4567 89AB CDEF"
    );
    assert_eq!(short_fingerprint(Some("ABCD")), "ABCD");
}

#[gpui::test]
fn message_header_renders_and_toggles_details(cx: &mut TestAppContext) {
    let details = MessageDetails {
        from: vec![Recipient::named("Anna", "anna@example.com")],
        to: vec![Recipient::new("me@example.com")],
        message_id: Some("<m1@example.com>".to_owned()),
        ..Default::default()
    };
    let (view, cx) = cx.add_window_view(|_, cx| {
        MessageHeader::new(
            env(),
            Some("Anna".to_owned()),
            Some("anna@example.com".to_owned()),
            vec![Recipient::new("me@example.com")],
            vec![],
            Some(1_783_000_000_000),
            Some(EncryptionInfo {
                format: CryptoFormat::PgpMime,
                encrypted: true,
                decryption: DecryptionState::Ok,
                signature: SignatureState::Valid,
                signer_fingerprint: Some("0123456789ABCDEF0123456789ABCDEF".to_owned()),
                signer_address: Some("anna@example.com".to_owned()),
                pq: true,
            }),
            Some(details),
            cx,
        )
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("message-header").is_some());
    assert!(cx.debug_bounds("msg-avatar").is_some());
    assert!(cx.debug_bounds("encryption-status").is_some());
    view.read_with(cx, |view, _| {
        assert!(!view.details_open());
        assert_eq!(view.display_name(), "Anna");
    });
    cx.update(|_, app| {
        view.update(app, |view, cx| view.toggle_details(cx));
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert!(view.details_open()));
    assert!(cx.debug_bounds("message-details-panel").is_some());
}

#[gpui::test]
fn message_header_renders_across_themes_and_modes(cx: &mut TestAppContext) {
    for theme in Theme::ALL {
        for mode in [Mode::Light, Mode::Dark] {
            let env = ReaderEnv::new(theme, mode, Language::De);
            let (view, cx) = cx.add_window_view(|_, cx| {
                MessageHeader::new(
                    env,
                    None,
                    Some("anna@example.com".to_owned()),
                    vec![Recipient::new("me@example.com")],
                    vec![Recipient::new("cc@example.com")],
                    None,
                    None,
                    None,
                    cx,
                )
            });
            cx.run_until_parked();
            assert!(
                cx.debug_bounds("message-header").is_some(),
                "{theme:?} {mode:?}"
            );
            assert!(cx.debug_bounds("msg-avatar").is_some());
            view.read_with(cx, |view, _| {
                assert_eq!(view.display_name(), "anna@example.com")
            });
        }
    }
}
