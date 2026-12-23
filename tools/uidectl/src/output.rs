//! Salida de consola: detalle técnico opcional y formatos cortos.
//!
//! `nui` nunca imprime colores ni secuencias ANSI propias, así que su salida
//! sirve igual en una terminal, en un archivo de registro o en un pipe.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

static VERBOSE: AtomicBool = AtomicBool::new(false);

/// Activa el detalle técnico (`--verbose`). Se llama una vez, al arrancar.
pub fn set_verbose(enabled: bool) {
    VERBOSE.store(enabled, Ordering::Relaxed);
}

/// ¿Se pidió `--verbose`?
pub fn verbose() -> bool {
    VERBOSE.load(Ordering::Relaxed)
}

/// Imprime una línea solo con `--verbose`.
pub fn detail(text: impl AsRef<str>) {
    if verbose() {
        println!("{}", text.as_ref());
    }
}

/// Tamaño legible con coma decimal: `512 B`, `12,3 KB`, `4,0 MB`.
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit]).replace('.', ",")
}

/// Duración legible: `4,2 s` o `2 min 05 s`.
pub fn duration(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs_f64();
    if seconds < 60.0 {
        return format!("{seconds:.1} s").replace('.', ",");
    }
    format!(
        "{} min {:02} s",
        elapsed.as_secs() / 60,
        elapsed.as_secs() % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tamanos_y_duraciones_legibles() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(1023), "1023 B");
        assert_eq!(size(1024), "1,0 KB");
        assert_eq!(size(12_595), "12,3 KB");
        assert_eq!(size(5 * 1024 * 1024 * 1024), "5,0 GB");
        assert_eq!(duration(Duration::from_millis(4210)), "4,2 s");
        assert_eq!(duration(Duration::from_secs(125)), "2 min 05 s");
    }
}
