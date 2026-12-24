//! The password: the age format with a scrypt recipient.

use std::io::{Read, Write};

use age::secrecy::SecretString;
use age::{DecryptError, Decryptor, Encryptor, scrypt};

/// 2^18 rounds: about a second and 256 MB on a computer of today. Fixed, so a file from a fast
/// computer opens on a slow one.
const WORK: u8 = 18;
/// The most work a file can ask for (1 GB): a hostile file cannot fill the memory.
const MAX_WORK: u8 = 20;

/// The first bytes of a locked file.
pub(crate) const MAGIC: &[u8] = b"age-encryption.org/v1\n";

pub(crate) enum Unlock {
    WrongPassword,
    Damaged,
    Io(std::io::Error),
}

/// Encrypts all of `input` into `output`; `false` from `go_on` stops it with `Interrupted`.
pub(crate) fn encrypt(
    mut input: impl Read,
    output: impl Write,
    password: &str,
    go_on: &dyn Fn() -> bool,
) -> std::io::Result<()> {
    let mut recipient = scrypt::Recipient::new(SecretString::from(password.to_owned()));
    recipient.set_work_factor(WORK);
    let encryptor = Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
        .map_err(std::io::Error::other)?;
    let mut writer = encryptor.wrap_output(output)?;
    copy(&mut input, &mut writer, go_on)?;
    writer.finish()?.flush()
}

/// Decrypts all of `input` into `output`.
pub(crate) fn decrypt(
    input: impl Read,
    mut output: impl Write,
    password: &str,
) -> std::result::Result<(), Unlock> {
    let decryptor = Decryptor::new(input).map_err(failed)?;
    if !decryptor.is_scrypt() {
        return Err(Unlock::Damaged);
    }
    let mut identity = scrypt::Identity::new(SecretString::from(password.to_owned()));
    identity.set_max_work_factor(MAX_WORK);
    let mut reader = decryptor
        .decrypt(std::iter::once(&identity as &dyn age::Identity))
        .map_err(failed)?;
    let mut buffer = vec![0; 256 * 1024];
    loop {
        // An error of the reader is a changed or cut file, or its disk; one of the writer is
        // this computer's disk.
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(Unlock::Damaged),
        };
        output.write_all(&buffer[..read]).map_err(Unlock::Io)?;
    }
    output.flush().map_err(Unlock::Io)
}

fn failed(e: DecryptError) -> Unlock {
    match e {
        DecryptError::DecryptionFailed
        | DecryptError::KeyDecryptionFailed
        | DecryptError::NoMatchingKeys => Unlock::WrongPassword,
        _ => Unlock::Damaged,
    }
}

pub(crate) fn copy(
    input: &mut impl Read,
    output: &mut impl Write,
    go_on: &dyn Fn() -> bool,
) -> std::io::Result<()> {
    let mut buffer = vec![0; 256 * 1024];
    loop {
        if !go_on() {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        let read = match input.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(read) => read,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        output.write_all(&buffer[..read])?;
    }
}
