//! Adversarial AEAD and replay-protection tests for `th-sync`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use th_sync::{ReplayGuard, SyncCipher, SyncError, DIR_C2S, DIR_S2C};

#[test]
fn rejects_flipped_aad_direction_replay_and_wrong_key() {
    let tx = SyncCipher::from_token("correct-shared-token-256", [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x01, 0x02]).unwrap();
    let rx = SyncCipher::from_token("correct-shared-token-256", [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x01, 0x02]).unwrap();
    let evil = SyncCipher::from_token("attacker-shared-token-256", [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x01, 0x02]).unwrap();
    let mut guard = ReplayGuard::new();

    // Valid counter 10.
    let f10 = tx.seal(DIR_C2S, 10, b"cmd-10").unwrap();
    assert_eq!(rx.open(DIR_C2S, &f10, &mut guard).unwrap(), b"cmd-10");

    // Replayed counter n-1 (9) rejected.
    let f9 = tx.seal(DIR_C2S, 9, b"cmd-9").unwrap();
    assert!(matches!(
        rx.open(DIR_C2S, &f9, &mut guard),
        Err(SyncError::ReplayDetected { got: 9, last_seen: 10 })
    ));

    // Flipped direction byte (1 -> 2) rejected.
    let mut bad_dir = tx.seal(DIR_C2S, 11, b"cmd-11").unwrap();
    bad_dir[0] = DIR_S2C;
    assert!(matches!(
        rx.open(DIR_C2S, &bad_dir, &mut guard),
        Err(SyncError::InvalidDirection { expected: DIR_C2S, got: DIR_S2C })
    ));

    // Flipped AAD salt byte rejected via AEAD authentication failure.
    let mut bad_aad = tx.seal(DIR_C2S, 11, b"cmd-11").unwrap();
    bad_aad[2] ^= 0xFF;
    assert!(matches!(
        rx.open(DIR_C2S, &bad_aad, &mut guard),
        Err(SyncError::DecryptionFailed)
    ));

    // Wrong shared key rejected.
    let wrong_key_frame = evil.seal(DIR_C2S, 11, b"cmd-11").unwrap();
    assert!(matches!(
        rx.open(DIR_C2S, &wrong_key_frame, &mut guard),
        Err(SyncError::DecryptionFailed)
    ));
}
