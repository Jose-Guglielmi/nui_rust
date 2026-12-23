//! Protocolo versionado para assets enviados por `nui dev`.

/// Versión actual del protocolo de assets.
pub const PROTOCOL_VERSION: u8 = 1;
/// Tamaño máximo de un asset transportado (10 MiB).
pub const MAX_ASSET_BYTES: usize = 10 * 1024 * 1024;
/// Longitud máxima de la ruta relativa transportada.
pub const MAX_ASSET_PATH_BYTES: usize = 4096;

/// Campos de una cabecera `ASSET` ya validada sintácticamente.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetHeader {
    /// Versión del protocolo.
    pub version: u8,
    /// Longitud en bytes UTF-8 de la ruta.
    pub path_len: usize,
    /// Longitud del payload binario.
    pub payload_len: usize,
    /// SHA-256 hexadecimal en minúsculas.
    pub sha256: String,
}

/// Codifica `ASSET 1 <path_len> <payload_len> <sha256>\n`, ruta UTF-8 y bytes.
pub fn encode_message(path: &str, payload: &[u8]) -> Result<Vec<u8>, String> {
    let normalized = validate_path(path)?;
    if normalized != path {
        return Err("la ruta de asset debe estar normalizada".into());
    }
    if payload.len() > MAX_ASSET_BYTES {
        return Err(format!(
            "asset demasiado grande: {} bytes (máximo {MAX_ASSET_BYTES})",
            payload.len()
        ));
    }
    let hash = sha256_hex(payload);
    let mut message = format!(
        "ASSET {PROTOCOL_VERSION} {} {} {hash}\n",
        path.len(),
        payload.len()
    )
    .into_bytes();
    message.extend_from_slice(path.as_bytes());
    message.extend_from_slice(payload);
    Ok(message)
}

/// Parsea una cabecera de asset, incluyendo sus límites antes de reservar memoria.
pub fn parse_header(line: &str) -> Result<AssetHeader, String> {
    let line = line.trim_end_matches(['\r', '\n']);
    let fields: Vec<_> = line.split_whitespace().collect();
    let ["ASSET", version, path_len, payload_len, sha256] = fields.as_slice() else {
        return Err("cabecera ASSET inválida".into());
    };
    let version = version
        .parse::<u8>()
        .map_err(|_| "versión de asset inválida")?;
    if version != PROTOCOL_VERSION {
        return Err(format!("versión de asset no soportada: {version}"));
    }
    let path_len = path_len
        .parse::<usize>()
        .map_err(|_| "longitud de ruta de asset inválida")?;
    if path_len == 0 || path_len > MAX_ASSET_PATH_BYTES {
        return Err("longitud de ruta de asset fuera de rango".into());
    }
    let payload_len = payload_len
        .parse::<usize>()
        .map_err(|_| "longitud de payload de asset inválida")?;
    if payload_len > MAX_ASSET_BYTES {
        return Err(format!(
            "asset demasiado grande: {payload_len} bytes (máximo {MAX_ASSET_BYTES})"
        ));
    }
    if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("SHA-256 de asset inválido".into());
    }
    Ok(AssetHeader {
        version,
        path_len,
        payload_len,
        sha256: sha256.to_ascii_lowercase(),
    })
}

/// Acepta únicamente rutas relativas normalizadas dentro de `assets/`.
pub fn validate_path(path: &str) -> Result<String, String> {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains('\0')
        || path.contains(':')
    {
        return Err("ruta de asset inválida".into());
    }
    let parts: Vec<_> = path.split('/').collect();
    if parts.len() < 2
        || parts[0] != "assets"
        || parts
            .iter()
            .any(|part| part.is_empty() || *part == "." || *part == "..")
    {
        return Err("el asset debe estar dentro de assets/".into());
    }
    Ok(parts.join("/"))
}

/// Valida ruta y hash antes de aplicar un payload recibido por TCP.
pub fn verify_payload(path: &str, expected_sha256: &str, payload: &[u8]) -> Result<(), String> {
    let normalized = validate_path(path)?;
    if normalized != path {
        return Err("la ruta de asset debe estar normalizada".into());
    }
    if payload.len() > MAX_ASSET_BYTES {
        return Err(format!(
            "asset demasiado grande: {} bytes (máximo {MAX_ASSET_BYTES})",
            payload.len()
        ));
    }
    if !sha256_hex(payload).eq_ignore_ascii_case(expected_sha256) {
        return Err("el hash SHA-256 del asset no coincide".into());
    }
    Ok(())
}

/// Calcula SHA-256 sin dependencias externas.
pub fn sha256_hex(bytes: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut state = [
        0x6a09e667_u32,
        0xbb67ae85,
        0x3c6ef372,
        0xa54ff53a,
        0x510e527f,
        0x9b05688c,
        0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (bytes.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((bytes.len() + 72).div_ceil(64) * 64);
    padded.extend_from_slice(bytes);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut words = [0_u32; 64];
        for (index, word) in words[..16].iter_mut().enumerate() {
            let offset = index * 4;
            *word = u32::from_be_bytes([
                chunk[offset],
                chunk[offset + 1],
                chunk[offset + 2],
                chunk[offset + 3],
            ]);
        }
        for index in 16..64 {
            let x = words[index - 15];
            let y = words[index - 2];
            let sigma0 = x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3);
            let sigma1 = y.rotate_right(17) ^ y.rotate_right(19) ^ (y >> 10);
            words[index] = words[index - 16]
                .wrapping_add(sigma0)
                .wrapping_add(words[index - 7])
                .wrapping_add(sigma1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for index in 0..64 {
            let sum1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choose = (e & f) ^ (!e & g);
            let temp1 = h
                .wrapping_add(sum1)
                .wrapping_add(choose)
                .wrapping_add(K[index])
                .wrapping_add(words[index]);
            let sum0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = sum0.wrapping_add(majority);
            (h, g, f, e, d, c, b, a) = (
                g,
                f,
                e,
                d.wrapping_add(temp1),
                c,
                b,
                a,
                temp1.wrapping_add(temp2),
            );
        }
        for (target, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *target = target.wrapping_add(value);
        }
    }
    state.iter().map(|word| format!("{word:08x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_usa_vectores_conocidos() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn mensaje_versionado_incluye_ruta_hash_y_bytes() {
        let message = encode_message("assets/icon.png", b"png").unwrap();
        let separator = message.iter().position(|byte| *byte == b'\n').unwrap();
        let (header, rest) = message.split_at(separator);
        let rest = &rest[1..];
        let header = std::str::from_utf8(header).unwrap();
        let parsed = parse_header(&format!("{header}\n")).unwrap();
        assert_eq!(parsed.version, 1);
        assert_eq!(parsed.path_len, "assets/icon.png".len());
        assert_eq!(parsed.payload_len, 3);
        assert_eq!(parsed.sha256, sha256_hex(b"png"));
        assert_eq!(&rest[..parsed.path_len], b"assets/icon.png");
        assert_eq!(&rest[parsed.path_len..], b"png");
        verify_payload("assets/icon.png", &parsed.sha256, b"png").unwrap();
        assert!(verify_payload("assets/icon.png", &"0".repeat(64), b"png").is_err());
    }

    #[test]
    fn rechaza_rutas_no_confinadas_y_payload_excesivo() {
        for path in [
            "../secret.png",
            "assets/../secret.png",
            "/tmp/icon.png",
            "assets\\icon.png",
            "src/icon.png",
        ] {
            assert!(validate_path(path).is_err(), "{path}");
        }
        assert!(encode_message("assets/icon.png", &vec![0; MAX_ASSET_BYTES + 1]).is_err());
        assert!(
            parse_header(&format!(
                "ASSET 1 16 {} {}\n",
                MAX_ASSET_BYTES + 1,
                sha256_hex(b"")
            ))
            .is_err()
        );
    }
}
