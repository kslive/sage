//! Account → secret file name, one function per app convention
//! ([`crate::SecretStoreConfig::file_name`]).

/// The account itself is the file name (accounts without `/`, e.g. `deepseek-api-key`).
pub fn raw(account: &str) -> String {
    account.to_owned()
}

/// Swift `account.addingPercentEncoding(withAllowedCharacters: .alphanumerics)` (accounts that
/// embed a path, e.g. `sage.git.token:/Users/me/Vault`).
///
/// Foundation keeps only 7-bit ASCII members of the allowed set ("Non-7-bit ASCII characters in
/// allowedCharacters are ignored"): although `.alphanumerics` is Unicode L*/M*/N*, every
/// non-ASCII scalar — Cyrillic letters included — is percent-encoded, byte by byte of its UTF-8
/// form, uppercase hex. So the result is `[A-Za-z0-9]` + `%XX` only. Verified against
/// Foundation on macOS 26.5 (see the `foundation_oracle` test vectors).
pub fn percent_encoded_alphanumerics(account: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(account.len() * 3);
    for &b in account.as_bytes() {
        if b.is_ascii_alphanumeric() {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[usize::from(b >> 4)] as char);
            out.push(HEX[usize::from(b & 0x0F)] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_is_identity() {
        assert_eq!(raw("deepseek-api-key"), "deepseek-api-key");
    }

    /// Outputs of `s.addingPercentEncoding(withAllowedCharacters: .alphanumerics)` produced by
    /// `swift` (Foundation, macOS 26.5) for each input.
    #[test]
    fn foundation_oracle() {
        let cases = [
            ("sage.git.token:/Users/a b/Vault", "sage%2Egit%2Etoken%3A%2FUsers%2Fa%20b%2FVault"),
            ("sage.deepseek.key", "sage%2Edeepseek%2Ekey"),
            (
                "sage.git.token:/Users/demo/Documents/demo-space",
                "sage%2Egit%2Etoken%3A%2FUsers%2Fdemo%2FDocuments%2Fdemo%2Dspace",
            ),
            // Cyrillic letters are Unicode L* but NOT kept: Foundation ignores non-ASCII allowed chars.
            (
                "sage.git.token:/Users/я/Заметки-2",
                "sage%2Egit%2Etoken%3A%2FUsers%2F%D1%8F%2F%D0%97%D0%B0%D0%BC%D0%B5%D1%82%D0%BA%D0%B8%2D2",
            ),
            ("a_b~c-d+e=f&g?h#i%j", "a%5Fb%7Ec%2Dd%2Be%3Df%26g%3Fh%23i%25j"),
            ("é\u{0301}x", "%C3%A9%CC%81x"),
            ("Ⅻ²½٣", "%E2%85%AB%C2%B2%C2%BD%D9%A3"),
            ("😀a", "%F0%9F%98%80a"),
            ("日本語", "%E6%97%A5%E6%9C%AC%E8%AA%9E"),
            ("\u{200D}\u{00A0}", "%E2%80%8D%C2%A0"),
            ("Ab9", "Ab9"),
            ("\u{E000}\u{10FFFD}", "%EE%80%80%F4%8F%BF%BD"),
            ("", ""),
        ];
        for (input, want) in cases {
            assert_eq!(percent_encoded_alphanumerics(input), want, "{input:?}");
        }
    }
}
