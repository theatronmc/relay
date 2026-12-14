/// Canonical form of a hostname taken from a handshake: strict IDNA to ASCII, then back to
/// Unicode, so equivalent spellings compare equal. `None` when it is not a valid domain.
pub fn normalize(name: &str) -> Option<String> {
    let ascii = idna::domain_to_ascii_strict(name).ok()?;
    let (unicode, result) = idna::domain_to_unicode(&ascii);
    result.ok().map(|()| unicode)
}
