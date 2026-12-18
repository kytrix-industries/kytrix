use std::io;

use smol_str::SmolStr;

use crate::error::{KeyringError, map_delete_result, map_get_result, map_keyring_error};

#[test]
fn keyring_error_mapping_covers_variants() {
    assert_eq!(
        map_keyring_error(keyring::Error::NoStorageAccess(Box::new(io::Error::other(
            "locked"
        )))),
        KeyringError::Unavailable(SmolStr::new_static("locked"))
    );
    assert_eq!(
        map_keyring_error(keyring::Error::NoDefaultStore),
        KeyringError::Unavailable(SmolStr::new_static("no default credential store"))
    );
    assert!(matches!(
        map_keyring_error(keyring::Error::Invalid("k".to_owned(), "v".to_owned())),
        KeyringError::Io(_)
    ));
    assert!(matches!(
        map_keyring_error(keyring::Error::TooLong("secret".to_owned(), 256)),
        KeyringError::Io(_)
    ));
    assert!(matches!(
        map_keyring_error(keyring::Error::BadEncoding(vec![0xff])),
        KeyringError::Io(_)
    ));
}

#[test]
fn keyring_result_mapping_handles_success_missing_and_errors() {
    assert_eq!(
        map_get_result(Ok("pw".to_owned()))
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some("pw")
    );
    assert_eq!(map_get_result(Err(keyring::Error::NoEntry)).unwrap(), None);
    assert!(matches!(
        map_get_result(Err(keyring::Error::NoDefaultStore)),
        Err(KeyringError::Unavailable(_))
    ));
    assert!(matches!(
        map_get_result(Err(keyring::Error::TooLong("pw".to_owned(), 64))),
        Err(KeyringError::Io(_))
    ));

    assert!(map_delete_result(Ok(())).is_ok());
    assert!(map_delete_result(Err(keyring::Error::NoEntry)).is_ok());
    assert!(matches!(
        map_delete_result(Err(keyring::Error::NoDefaultStore)),
        Err(KeyringError::Unavailable(_))
    ));
    assert!(matches!(
        map_delete_result(Err(keyring::Error::Invalid(
            "account".to_owned(),
            "empty".to_owned()
        ))),
        Err(KeyringError::Io(_))
    ));
}

#[test]
fn keyring_error_display_messages() {
    let unavailable = KeyringError::Unavailable(SmolStr::new_static("locked"));
    let io_err = KeyringError::Io(SmolStr::new_static("pipe broken"));
    assert!(unavailable.to_string().contains("locked"));
    assert!(io_err.to_string().contains("pipe broken"));
}
