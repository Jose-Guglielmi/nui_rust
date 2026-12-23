//! 014-B2.3: grafos reactivos al azar, con semilla fija, contra un modelo de
//! referencia. Datos sintéticos.
//!
//! Cada valor lleva el conjunto de cuentas de las que deriva. Un frame dice de quién es
//! su página: si muestra algo que deriva de otra cuenta, es una fuga, sin importar por
//! qué camino llegó. Al asentarse, cada `Computed` se compara con la misma cuenta
//! hecha de una vez sobre las fuentes.
//!
//! `NUI_014B23_SEMILLAS` y `NUI_014B23_OPERACIONES` alargan la corrida.

mod cuentas_014b23;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use cuentas_014b23::{Bucle, Mundo, en_serie};
use engine::state::binding::bind_text;
use engine::state::{Computed, Effect, ManualFlight, Resource, Signal};
use ui::nav::Navigator;

/// (cuentas de las que deriva, número).
type Dato = (u8, i64);
const VACIO: Dato = (0, 0);
const HOJAS: usize = 6;
const RECURSOS: usize = 3;
const NODOS: usize = 14;

struct Azar(u64);

impl Azar {
    fn hasta(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % n
    }
}

#[derive(Clone, Copy)]
enum Fuente {
    Hoja(usize),
    Recurso(usize),
    Nodo(usize),
}

#[derive(Clone)]
enum Regla {
    Suma(Vec<Fuente>),
    /// Lee una u otra según la primera: dependencias que cambian.
    Elige(Fuente, Fuente, Fuente),
    /// Colapsa muchos valores en pocos: corta la propagación por igualdad.
    Signo(Fuente),
}

#[derive(Clone)]
struct Fuentes {
    hojas: Vec<Signal<Dato>>,
    recursos: Vec<Resource<Dato, String>>,
}

fn aplicar(regla: &Regla, leer: &dyn Fn(Fuente) -> Dato) -> Dato {
    match regla {
        Regla::Suma(fuentes) => fuentes.iter().fold(VACIO, |(de, suma), f| {
            let (tambien, n) = leer(*f);
            (de | tambien, (suma + n) % 1_000_003)
        }),
        Regla::Elige(cual, si, no) => {
            let (de, n) = leer(*cual);
            let (tambien, valor) = leer(if n % 2 == 0 { *si } else { *no });
            (de | tambien, valor)
        }
        Regla::Signo(f) => {
            let (de, n) = leer(*f);
            (de, n.signum())
        }
    }
}

impl Fuentes {
    fn leer(&self, f: Fuente) -> Dato {
        match f {
            Fuente::Hoja(i) => self.hojas[i].get(),
            Fuente::Recurso(i) => self.recursos[i].value().unwrap_or(VACIO),
            Fuente::Nodo(_) => unreachable!("lo resuelve quien llama"),
        }
    }

    /// Modelo de referencia: todo el grafo, en orden y sin memoria.
    fn puro(&self, reglas: &[Regla]) -> Vec<Dato> {
        let mut valores: Vec<Dato> = Vec::new();
        for regla in reglas {
            let valor = aplicar(regla, &|f| match f {
                Fuente::Nodo(i) => valores[i],
                otra => self.leer(otra),
            });
            valores.push(valor);
        }
        valores
    }

    fn vaciar(&self) {
        for hoja in &self.hojas {
            hoja.set(VACIO);
        }
        for recurso in &self.recursos {
            recurso.reset();
        }
    }
}

fn fuente(azar: &mut Azar, nodos: usize) -> Fuente {
    match azar.hasta(if nodos == 0 { 2 } else { 6 }) {
        0 => Fuente::Hoja(azar.hasta(HOJAS)),
        1 => Fuente::Recurso(azar.hasta(RECURSOS)),
        // Con preferencia por los últimos: cadenas largas.
        _ => Fuente::Nodo(nodos - 1 - azar.hasta(nodos.min(3))),
    }
}

fn grafo(azar: &mut Azar, f: &Fuentes) -> (Vec<Regla>, Vec<Computed<Dato>>) {
    let (mut reglas, mut nodos) = (Vec::new(), Vec::<Computed<Dato>>::new());
    for n in 0..NODOS {
        let mut otra = || fuente(azar, n);
        let (a, b, c) = (otra(), otra(), otra());
        let regla = match azar.hasta(5) {
            0 | 1 => Regla::Suma(vec![a, b, c]),
            2 | 3 => Regla::Elige(a, b, c),
            _ => Regla::Signo(a),
        };
        let (f, propia, previos) = (f.clone(), regla.clone(), nodos.clone());
        nodos.push(Computed::new(move || {
            aplicar(&propia, &|fuente| match fuente {
                Fuente::Nodo(i) => previos[i].get(),
                otra => f.leer(otra),
            })
        }));
        reglas.push(regla);
    }
    (reglas, nodos)
}

/// Texto de una página: de quién es y qué muestra.
fn pagina(quien: usize, valores: &[Dato]) -> String {
    let valores: Vec<String> = valores.iter().map(|(de, n)| format!("{de}:{n}")).collect();
    format!("de {quien} {}", valores.join(" "))
}

/// Ninguna página muestra algo que derive de una cuenta que no sea la suya.
fn revisar(frame: &str, contexto: &str) {
    for texto in frame.split('|').filter(|t| t.starts_with("de ")) {
        let mut partes = texto.split(' ').skip(1);
        let quien: u8 = partes.next().unwrap().parse().unwrap();
        for valor in partes {
            let de: u8 = valor.split(':').next().unwrap().parse().unwrap();
            assert_eq!(de & !(1 << quien), 0, "fuga en «{texto}»; {contexto}");
        }
    }
}

struct Corrida {
    cambios: usize,
    frames: usize,
}

fn correr(semilla: u64, operaciones: usize) -> Corrida {
    let mut azar = Azar(semilla.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let serie = en_serie();
    let f = Fuentes {
        hojas: (0..HOJAS).map(|_| Signal::new(VACIO)).collect(),
        recursos: (0..RECURSOS).map(|_| Resource::new()).collect(),
    };
    let cuenta = Signal::new(None::<usize>);
    let (reglas, nodos) = grafo(&mut azar, &f);
    // Con `reset_to` la salida y la entrada van juntas: un efecto puede ver la mezcla.
    let con_reset_to = semilla.is_multiple_of(3);
    let mezclas = Arc::new(Mutex::new(Vec::new()));
    let efectos: Vec<Effect> = (0..3)
        .map(|_| {
            let (nodo, cuenta) = (nodos[azar.hasta(NODOS)].clone(), cuenta.clone());
            let mezclas = Arc::clone(&mezclas);
            Effect::new(move || {
                let ((de, _), quien) = (nodo.get(), cuenta.get());
                if quien.is_some_and(|quien| de & !(1 << quien) != 0) {
                    mezclas.lock().unwrap().push((quien, de));
                }
            })
        })
        .collect();
    let bucle = if azar.hasta(2) == 0 {
        Bucle::AtiendeAvisos
    } else {
        Bucle::UnDrenajePorFrame
    };
    let siguiente = Rc::new(RefCell::new(None::<usize>));
    let mut w = {
        let (f, cuenta, nodos, siguiente) = (
            f.clone(),
            cuenta.clone(),
            nodos.clone(),
            Rc::clone(&siguiente),
        );
        let vistos: Vec<Computed<Dato>> = (0..3).map(|i| nodos[NODOS - 1 - i].clone()).collect();
        Mundo::con_serie(serie, bucle, move |nav: &Navigator| {
            for ruta in ["inicio", "detalle"] {
                let (cuenta, vistos) = (cuenta.clone(), vistos.clone());
                nav.route(ruta, move |ui, _| {
                    let quien = cuenta.get().expect("una página privada tiene dueño");
                    let rotulo = ui.text("").mount();
                    let vistos = vistos.clone();
                    let texto = Computed::new(move || {
                        pagina(quien, &vistos.iter().map(|v| v.get()).collect::<Vec<_>>())
                    });
                    bind_text(ui.tree_mut(), rotulo.id(), texto.signal());
                    ui.scope().on_cleanup(move || drop(texto));
                });
            }
            nav.route("login", |ui, _| {
                let _ = ui.text("Entrar").mount();
            });
            let otro = nav.clone();
            nav.route("cambio", move |_, _| {
                f.vaciar();
                let entra = *siguiente.borrow();
                cuenta.set(entra);
                otro.reset_to(if entra.is_some() { "inicio" } else { "login" });
            });
            nav.start("login");
        })
    };
    let mut vuelos: Vec<(ManualFlight<Dato, String>, Option<usize>)> = Vec::new();
    let mut hechas = Corrida {
        cambios: 0,
        frames: 0,
    };
    for operacion in 0..operaciones {
        let contexto = format!("semilla {semilla}, operación {operacion}");
        let adentro = cuenta.get();
        let numero = operacion as i64 + 1;
        let mio = |quien: usize| (1_u8 << quien, numero % 97);
        match azar.hasta(20) {
            0..=4 => {
                if let Some(quien) = adentro {
                    f.hojas[azar.hasta(HOJAS)].set(mio(quien));
                }
            }
            5 => {
                if let Some(quien) = adentro {
                    let r = &f.recursos[azar.hasta(RECURSOS)];
                    let _ = r.start() && r.resolve(mio(quien));
                }
            }
            6 => {
                if let Some(vuelo) = f.recursos[azar.hasta(RECURSOS)].start_flight() {
                    vuelos.push((vuelo, adentro));
                }
            }
            7 | 8 => {
                // Una respuesta, quizá de una cuenta que ya salió.
                if !vuelos.is_empty() {
                    let (vuelo, de) = vuelos.swap_remove(azar.hasta(vuelos.len()));
                    let publicada = match de {
                        Some(quien) if azar.hasta(4) > 0 => vuelo.resolve(mio(quien)),
                        _ => vuelo.fail("sin red".into()),
                    };
                    // Lo que se abre entre la salida y la entrada no es de nadie, y vale.
                    assert!(
                        !publicada || de.is_none() || de == adentro,
                        "{contexto}: de {de:?}, adentro {adentro:?}"
                    );
                }
            }
            9 => {
                f.recursos[azar.hasta(RECURSOS)].cancel();
            }
            10 => {
                f.recursos[azar.hasta(RECURSOS)].reset();
            }
            11 => {
                if adentro.is_some() && w.nav.current().is_some_and(|r| r != "login") {
                    w.nav.push("detalle");
                }
            }
            12 => {
                w.nav.pop();
            }
            13 => {
                let n = [usize::MAX, 1, 2, 5, 11][azar.hasta(5)];
                w.limitar(n);
            }
            14 | 15 => {
                let entra = [None, Some(0), Some(1), Some(2)][azar.hasta(4)];
                let destino = if entra.is_some() { "inicio" } else { "login" };
                hechas.cambios += 1;
                if con_reset_to && azar.hasta(2) == 0 {
                    *siguiente.borrow_mut() = entra;
                    assert!(w.nav.reset_to("cambio"));
                    // Lo aplica antes de cualquier otra operación, como la app.
                    w.asentar();
                } else {
                    let (sale, afuera, llega) = (f.clone(), cuenta.clone(), cuenta.clone());
                    let propias = f.clone();
                    let cambio = w.nav.switch_session(
                        destino,
                        move || {
                            afuera.set(None);
                            sale.vaciar();
                        },
                        move || {
                            llega.set(entra);
                            if let Some(quien) = entra {
                                propias.hojas[quien].set((1 << quien, 7));
                            }
                        },
                    );
                    assert!(cambio);
                }
            }
            16 | 17 => {
                w.frame();
            }
            _ => {
                w.asentar();
                let esperado = f.puro(&reglas);
                let actual: Vec<Dato> = nodos.iter().map(|n| n.get()).collect();
                assert_eq!(actual, esperado, "{contexto}");
                assert_eq!(w.nav.switch_failure(), None, "{contexto}");
                if let Some(quien) = cuenta.get()
                    && w.nav.current().is_some_and(|r| r != "login")
                {
                    let vistos: Vec<Dato> = (0..3).map(|i| esperado[NODOS - 1 - i]).collect();
                    let pantalla = w.pantalla();
                    let ultima = pantalla.split('|').next_back().unwrap();
                    assert_eq!(ultima, pagina(quien, &vistos), "{contexto}");
                }
            }
        }
        hechas.frames += w.frames.len();
        w.frames
            .drain(..)
            .for_each(|frame| revisar(&frame, &contexto));
        if !con_reset_to {
            assert_eq!(*mezclas.lock().unwrap(), [], "{contexto}");
        }
    }
    drop(efectos);
    hechas
}

#[test]
fn grafos_al_azar_contra_el_modelo() {
    let leer = |nombre: &str, por_defecto| {
        (std::env::var(nombre).ok()).map_or(por_defecto, |v| v.parse().expect("un número"))
    };
    let semillas = leer("NUI_014B23_SEMILLAS", 40_u64);
    let operaciones = leer("NUI_014B23_OPERACIONES", 3_000_u64) as usize;
    let (mut cambios, mut frames) = (0, 0);
    for semilla in 1..=semillas {
        let hechas = correr(semilla, operaciones);
        cambios += hechas.cambios;
        frames += hechas.frames;
    }
    println!(
        "semillas 1..={semillas}, {} operaciones, {cambios} cambios de cuenta, {frames} frames",
        semillas as usize * operaciones
    );
}
