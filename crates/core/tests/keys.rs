#![allow(missing_docs)]
use std::{fs::File, io::Read, sync::Arc};

use anyhow::Result;
use rstest::rstest;
use rustic_core::{
    ConfigOptions, Credentials, FileType, Id, KeyOptions, ReadBackend, Repository,
    RepositoryBackends, RepositoryOptions, WriteBackend,
};
use rustic_testing::backend::in_memory_backend::InMemoryBackend;
use sha2::{Digest, Sha256};

#[rstest]
#[case("test", true)]
#[case("test2", true)]
#[case("wrong", false)]
fn test_working_keys_passes(#[case] password: &str, #[case] should_work: bool) -> Result<()> {
    let be = InMemoryBackend::new();
    add_to_be(&be, FileType::Config, "tests/fixtures/config")?;
    add_to_be(&be, FileType::Key, "tests/fixtures/key1")?;
    add_to_be(&be, FileType::Key, "tests/fixtures/key2")?;

    let be = RepositoryBackends::new(Arc::new(be), None);
    let options = RepositoryOptions::default();
    let credentials = Credentials::password(password);
    let repo = Repository::new(&options, &be)?;
    if should_work {
        assert!(repo.open(&credentials).is_ok());
    } else {
        assert!(
            repo.open(&credentials)
                .is_err_and(|err| err.is_incorrect_password())
        );
    }
    Ok(())
}

#[test]
// using an invalid keyfile: Here the data in the keyfile is not valid
fn test_keys_failing_passes() -> Result<()> {
    let be = InMemoryBackend::new();
    add_to_be(&be, FileType::Config, "tests/fixtures/config")?;
    add_to_be(&be, FileType::Key, "tests/fixtures/key-failing")?;

    let be = RepositoryBackends::new(Arc::new(be), None);
    let options = RepositoryOptions::default();
    let repo = Repository::new(&options, &be)?;
    assert!(
        repo.open(&Credentials::password("test"))
            .is_err_and(|err| !err.is_incorrect_password())
    );
    Ok(())
}

#[rstest]
#[case::stray_key_listed_first(true)]
#[case::stray_key_listed_last(false)]
// a key file left by an interrupted `init` unwraps with the same password, but holds another
// master key: `open` must skip it and use the key file whose master key decrypts the config
fn test_stray_key_with_same_password_passes(#[case] stray_listed_first: bool) -> Result<()> {
    let be = Arc::new(InMemoryBackend::new());
    init_repo(&be)?;
    let key_id = be.list(FileType::Key)?[0];

    let (stray_id, stray_key) = loop {
        let other = Arc::new(InMemoryBackend::new());
        init_repo(&other)?;
        let id = other.list(FileType::Key)?[0];
        if (id < key_id) == stray_listed_first {
            break (id, other.read_full(FileType::Key, &id)?);
        }
    };
    be.write_bytes(FileType::Key, &stray_id, true, stray_key.into())?;

    let repo = Repository::new(
        &RepositoryOptions::default(),
        &RepositoryBackends::new(be, None),
    )?;
    let res = repo.open(&Credentials::password("test"));
    assert!(res.is_ok(), "open failed: {:?}", res.err());
    Ok(())
}

fn init_repo(be: &Arc<InMemoryBackend>) -> Result<()> {
    let repo = Repository::new(
        &RepositoryOptions::default(),
        &RepositoryBackends::new(be.clone(), None),
    )?;
    _ = repo.init(
        &Credentials::password("test"),
        &KeyOptions::default(),
        &ConfigOptions::default(),
    )?;
    Ok(())
}

#[rstest]
#[case::zero_n(0, 8, 6)]
#[case::excessive_memory(1 << 31, 8, 1)]
#[case::excessive_work(1 << 15, 8, 1 << 20)]
// using a keyfile with invalid or excessive scrypt parameters: The key must be rejected
// before running scrypt instead of panicking, aborting on allocation failure or running for hours
fn test_keys_with_excessive_scrypt_params_fail(
    #[case] n: u32,
    #[case] r: u32,
    #[case] p: u32,
) -> Result<()> {
    let mut key: serde_json::Value =
        serde_json::from_slice(&std::fs::read("tests/fixtures/key1")?)?;
    key["N"] = n.into();
    key["r"] = r.into();
    key["p"] = p.into();

    let be = InMemoryBackend::new();
    add_to_be(&be, FileType::Config, "tests/fixtures/config")?;
    add_bytes_to_be(&be, FileType::Key, serde_json::to_vec(&key)?)?;

    let be = RepositoryBackends::new(Arc::new(be), None);
    let options = RepositoryOptions::default();
    let repo = Repository::new(&options, &be)?;
    assert!(
        repo.open(&Credentials::password("test"))
            .is_err_and(|err| !err.is_incorrect_password())
    );
    Ok(())
}

fn add_to_be(be: &impl WriteBackend, tpe: FileType, file: &str) -> Result<()> {
    let mut bytes = Vec::new();
    _ = File::open(file)?.read_to_end(&mut bytes)?;
    add_bytes_to_be(be, tpe, bytes)
}

fn add_bytes_to_be(be: &impl WriteBackend, tpe: FileType, bytes: Vec<u8>) -> Result<()> {
    let id = Id::new(Sha256::digest(&bytes).into());
    be.write_bytes(tpe, &id, true, bytes.into())?;
    Ok(())
}
