//! Traducción de la acción y los flags de un `KeyEvent` de Android. Lógica pura: sus tests se
//! ejecutan en escritorio desde `engine`.

/// `AKEY_EVENT_ACTION_DOWN`.
const ACTION_DOWN: u32 = 0;
/// `AKEY_EVENT_ACTION_UP`.
const ACTION_UP: u32 = 1;
/// `AKEY_EVENT_FLAG_CANCELED`.
const FLAG_CANCELED: u32 = 0x20;

/// `true` si la tecla se pulsa y `false` si se suelta. `None` si la acción no pulsa ni suelta nada: `ACTION_MULTIPLE` (texto sin
/// tecla, obsoleta) y las que Android pueda agregar.
pub(super) fn pressed(action: u32) -> Option<bool> {
    match action {
        ACTION_DOWN => Some(true),
        ACTION_UP => Some(false),
        _ => None,
    }
}

/// ¿Es un `ACTION_UP` con el que el sistema anula la pulsación?
pub(super) fn is_cancelled(action: u32, flags: u32) -> bool {
    action == ACTION_UP && flags & FLAG_CANCELED != 0
}

/// Shift, Ctrl, Alt y Meta de un `metaState` (`AMETA_*`), sin distinguir izquierda y derecha.
pub(super) fn modifiers(meta_state: u32) -> [bool; 4] {
    const SHIFT: u32 = 0x1 | 0x40 | 0x80;
    const CTRL: u32 = 0x1000 | 0x2000 | 0x4000;
    const ALT: u32 = 0x2 | 0x10 | 0x20;
    const META: u32 = 0x1_0000 | 0x2_0000 | 0x4_0000;
    [SHIFT, CTRL, ALT, META].map(|mask| meta_state & mask != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solo_down_y_up_cambian_el_estado() {
        assert_eq!(pressed(0), Some(true));
        assert_eq!(pressed(1), Some(false));
        assert_eq!(pressed(2), None, "ACTION_MULTIPLE no suelta la tecla");
        assert_eq!(pressed(3), None);
        assert_eq!(pressed(u32::MAX), None);
    }

    #[test]
    fn cada_modificador_de_cualquier_lado() {
        for (meta, esperado) in [
            (0x41, [true, false, false, false]),
            (0x81, [true, false, false, false]),
            (0x3000, [false, true, false, false]),
            (0x5000, [false, true, false, false]),
            (0x12, [false, false, true, false]),
            (0x22, [false, false, true, false]),
            (0x3_0000, [false, false, false, true]),
            (0x5_0000, [false, false, false, true]),
            (0x3041, [true, true, false, false]),
            (0x7_70f3, [true; 4]),
        ] {
            assert_eq!(modifiers(meta), esperado, "{meta:#x}");
        }
    }

    #[test]
    fn un_solo_lado_sin_el_bit_generico_tambien_cuenta() {
        assert_eq!(modifiers(0x80), [true, false, false, false]);
        assert_eq!(modifiers(0x4000), [false, true, false, false]);
    }

    #[test]
    fn los_bloqueos_y_fn_no_son_modificadores() {
        // SYM, FUNCTION, CAPS_LOCK, NUM_LOCK y SCROLL_LOCK.
        assert_eq!(
            modifiers(0x4 | 0x8 | 0x10_0000 | 0x20_0000 | 0x40_0000),
            [false; 4]
        );
        assert_eq!(modifiers(0), [false; 4]);
    }

    #[test]
    fn solo_un_up_puede_estar_cancelado() {
        assert!(is_cancelled(1, 0x20));
        assert!(is_cancelled(1, 0x20 | 0x8 | 0x40), "junto a otros flags");
        assert!(!is_cancelled(1, 0));
        // FROM_SYSTEM, VIRTUAL_HARD_KEY, LONG_PRESS, CANCELED_LONG_PRESS, TRACKING, FALLBACK.
        assert!(!is_cancelled(1, 0x8 | 0x40 | 0x80 | 0x100 | 0x200 | 0x400));
        assert!(!is_cancelled(0, 0x20));
    }
}
