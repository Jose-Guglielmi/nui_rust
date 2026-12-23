//! 014-B2.3 (ASYNC-037): ningún frame, acción ni efecto de una cuenta usa datos de la
//! anterior. Se revisa CADA frame, no el estado final. Datos sintéticos.
//!
//! Salvo que se diga otra cosa, cada caso corre con los dos órdenes de bucle del arnés
//! y con el drenaje limitado a una, tres y todas las invocaciones: el resultado no
//! puede depender de cuánto entra en un frame.

mod cuentas_014b23;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use cuentas_014b23::*;
use engine::state::binding::{bind_text, bind_with_fn};
use engine::state::{
    Admission, Computed, Effect, Resource, ResourceState, SessionHandle, Signal, TaskHandle,
    TaskOptions, default_executor,
};
use engine::taffy::Display;
use ui::UiContext;
use ui::app::App;
use ui::nav::{Navigator, SwitchFailure};
use ui::restore::{Config, RestorationRegistry};

type Pedidos = Vec<(String, i64)>;

const ENTORNOS: [(Bucle, Option<usize>); 6] = [
    (Bucle::AtiendeAvisos, None),
    (Bucle::AtiendeAvisos, Some(1)),
    (Bucle::AtiendeAvisos, Some(3)),
    (Bucle::UnDrenajePorFrame, None),
    (Bucle::UnDrenajePorFrame, Some(1)),
    (Bucle::UnDrenajePorFrame, Some(3)),
];

/// Quién pagó y cuánto.
type Pago = (Option<usize>, i64);
type Accion = Rc<dyn Fn()>;

/// Estado global: vive más que las páginas y lo reutilizan todas las cuentas.
#[derive(Clone)]
struct Modelo {
    nav: Navigator,
    cuenta: Signal<Option<usize>>,
    pedidos: Resource<Pedidos, String>,
    saldo: Signal<i64>,
    busqueda: Signal<String>,
    /// Lo que muestra «inicio».
    texto: Computed<String>,
    total: Computed<i64>,
    puede_pagar: Computed<bool>,
    sesion: Rc<RefCell<Option<SessionHandle>>>,
    /// (quién estaba adentro, total usado) de cada pago.
    pagos: Rc<RefCell<Vec<Pago>>>,
    /// Acciones del usuario disponibles en la página montada.
    boton: Rc<RefCell<Option<Accion>>>,
    montajes: Rc<RefCell<Vec<String>>>,
    ganchos: Rc<RefCell<HashMap<&'static str, Gancho>>>,
}

type Gancho = Box<dyn FnOnce(&Modelo)>;

fn pedidos_de(cuenta: usize) -> Pedidos {
    let pedidos = CUENTAS[cuenta].pedidos.iter();
    pedidos
        .map(|(id, monto)| ((*id).to_owned(), *monto))
        .collect()
}

impl Modelo {
    /// Pedidos → visibles → filtrados → subtotal → impuestos → total → texto.
    fn nuevo(nav: &Navigator) -> Self {
        let cuenta = Signal::new(None::<usize>);
        let pedidos: Resource<Pedidos, String> = Resource::new();
        let (saldo, busqueda) = (Signal::new(0), Signal::new(String::new()));
        let visibles = {
            let pedidos = pedidos.clone();
            Computed::new(move || match pedidos.snapshot() {
                ResourceState::Ready(p) => p,
                _ => Vec::new(),
            })
        };
        let filtrados = {
            let busqueda = busqueda.clone();
            Computed::new(move || {
                let filtro = busqueda.get();
                let mut pedidos = visibles.get();
                pedidos.retain(|(id, _)| id.contains(&filtro));
                pedidos
            })
        };
        let subtotal = {
            let filtrados = filtrados.clone();
            Computed::new(move || filtrados.get().iter().map(|(_, monto)| monto).sum::<i64>())
        };
        let impuestos = {
            let subtotal = subtotal.clone();
            Computed::new(move || subtotal.get() * 21 / 100)
        };
        let total = Computed::new(move || subtotal.get() + impuestos.get());
        let texto = {
            let (cuenta, total, saldo) = (cuenta.clone(), total.clone(), saldo.clone());
            Computed::new(move || {
                let quien = cuenta.get().map_or("nadie", |c| CUENTAS[c].marcador);
                let ids: Vec<String> = filtrados.get().into_iter().map(|(id, _)| id).collect();
                format!(
                    "{quien} {} saldo {} total {}",
                    ids.join(","),
                    saldo.get(),
                    total.get()
                )
            })
        };
        let puede_pagar = {
            let (total, saldo) = (total.clone(), saldo.clone());
            Computed::new(move || total.get() > 0 && saldo.get() >= total.get())
        };
        Self {
            nav: nav.clone(),
            cuenta,
            pedidos,
            saldo,
            busqueda,
            texto,
            total,
            puede_pagar,
            sesion: Rc::default(),
            pagos: Rc::default(),
            boton: Rc::default(),
            montajes: Rc::default(),
            ganchos: Rc::default(),
        }
    }

    fn limpiar(&self) {
        if let Some(sesion) = self.sesion.take() {
            let _ = sesion.close(Duration::ZERO);
        }
        self.cuenta.set(None);
        self.pedidos.reset();
        self.saldo.set(0);
        self.busqueda.set(String::new());
    }

    /// Como si la respuesta de la cuenta ya hubiera llegado: el dato está listo.
    fn entrar(&self, cuenta: usize) {
        *self.sesion.borrow_mut() = Some(default_executor().expect("ejecutor").open_session());
        self.cuenta.set(Some(cuenta));
        self.saldo.set(CUENTAS[cuenta].saldo);
        if self.pedidos.start() {
            assert!(self.pedidos.resolve(pedidos_de(cuenta)));
            return;
        }
        // Una tarea anterior que ignora la cancelación conserva su lugar en el recurso:
        // la carga de esta cuenta espera a que retorne.
        let sesion = self.sesion.borrow().clone().unwrap();
        let _ = (self.pedidos).load_cancellable_in(&sesion, TaskOptions::default(), move |_| {
            Ok(pedidos_de(cuenta))
        });
    }

    /// Espera la carga que quedó detrás de una tarea vieja.
    fn esperar_pedidos(&self) {
        hasta("llegan los pedidos", || self.pedidos.value().is_some());
    }

    fn cambiar(&self, destino: &str, entra: Option<usize>) -> bool {
        let (sale, llega) = (self.clone(), self.clone());
        self.nav.switch_session(
            destino,
            move || sale.limpiar(),
            move || {
                if let Some(cuenta) = entra {
                    llega.entrar(cuenta);
                }
            },
        )
    }

    fn gancho(&self, cual: &'static str) {
        let gancho = self.ganchos.borrow_mut().remove(cual);
        if let Some(gancho) = gancho {
            gancho(self);
        }
    }

    fn al(&self, cual: &'static str, gancho: impl FnOnce(&Self) + 'static) {
        self.ganchos.borrow_mut().insert(cual, Box::new(gancho));
    }

    /// Carga de la cuenta abierta que responde al soltar la compuerta, aunque se
    /// cancele.
    fn cargar_lenta(&self) -> (TaskHandle, mpsc::Sender<()>) {
        let ((arranco, espera), (abrir, compuerta)) = (mpsc::channel(), mpsc::channel::<()>());
        let datos = pedidos_de(self.cuenta.get().expect("hay alguien adentro"));
        let sesion = self.sesion.borrow().clone().expect("sesión abierta");
        let opciones = TaskOptions::default();
        let admision = (self.pedidos).load_cancellable_in(&sesion, opciones, move |_| {
            let _ = arranco.send(());
            let _ = compuerta.recv_timeout(TOPE);
            Ok(datos)
        });
        let (Admission::Accepted(h) | Admission::Replaced(h)) = admision else {
            panic!("rechazada");
        };
        espera.recv_timeout(TOPE).expect("arranca");
        (h, abrir)
    }
}

struct Caso {
    w: Mundo,
    m: Modelo,
}

/// Página privada: texto, importes y un botón que paga el total a la vista.
fn pagina(m: &Modelo, ui: &mut UiContext<'_>, ruta: &str) {
    m.montajes.borrow_mut().push(ruta.to_owned());
    let texto = ui.text("").mount();
    bind_text(ui.tree_mut(), texto.id(), m.texto.signal());
    let (de_la_accion, cuenta) = (m.clone(), m.cuenta.get());
    let accion: Rc<dyn Fn()> = Rc::new(move || {
        let m = &de_la_accion;
        if m.puede_pagar.get() {
            assert_eq!(m.cuenta.get(), cuenta, "la página es de otra cuenta");
            m.pagos.borrow_mut().push((cuenta, m.total.get()));
        }
    });
    *m.boton.borrow_mut() = Some(accion);
    let boton = Rc::clone(&m.boton);
    ui.scope().on_cleanup(move || drop(boton.take()));
}

impl Caso {
    /// Con A adentro y sus datos a la vista.
    fn con_a(entorno: (Bucle, Option<usize>)) -> Self {
        let serie = en_serie();
        let modelo = Rc::new(RefCell::new(None));
        let guardar = Rc::clone(&modelo);
        let w = Mundo::con_serie(serie, entorno.0, move |nav| {
            let m = Modelo::nuevo(nav);
            *guardar.borrow_mut() = Some(m.clone());
            for ruta in ["inicio", "clientes", "cliente", "pedidos"] {
                let m = m.clone();
                nav.route(ruta, move |ui, _| {
                    pagina(&m, ui, ruta);
                    let al_cerrar = m.clone();
                    ui.scope().on_cleanup(move || al_cerrar.gancho("cierre"));
                    m.gancho("montaje");
                });
            }
            nav.route("login", move |ui, _| {
                m.montajes.borrow_mut().push("login".into());
                let _ = ui.text("Entrar").mount();
            });
            nav.start("login");
        });
        let m = modelo.take().unwrap();
        let mut caso = Self { w, m };
        assert!(caso.m.cambiar("inicio", Some(0)));
        caso.w.asentar();
        caso.comprobar(0);
        if let Some(n) = entorno.1 {
            caso.w.limitar(n);
        }
        caso.olvidar_frames();
        caso
    }

    fn olvidar_frames(&mut self) {
        self.w.frames.clear();
        self.m.montajes.borrow_mut().clear();
        self.m.pagos.borrow_mut().clear();
    }

    /// Un frame y, antes del siguiente, un toque en el botón si la página lo tiene.
    fn frame(&mut self) -> bool {
        let otro = self.w.frame();
        let accion = self.m.boton.borrow().clone();
        if let Some(accion) = accion {
            accion();
        }
        otro || self.w.runtime.has_pending()
    }

    fn asentar(&mut self) -> usize {
        for hechos in 1..20_000 {
            if !self.frame() {
                return hechos;
            }
        }
        panic!("la app no deja de pedir frames");
    }

    /// Aplica lo pedido. El primer frame todavía muestra a quien estaba.
    fn aplicar(&mut self) -> usize {
        self.frame();
        self.w.frames.clear();
        // Un toque de ese frame fue de quien estaba, con lo suyo.
        self.m
            .pagos
            .borrow_mut()
            .retain(|(quien, _)| *quien == self.m.cuenta.get());
        self.asentar()
    }

    fn esperado(cuenta: usize) -> String {
        let c = &CUENTAS[cuenta];
        let ids: Vec<&str> = c.pedidos.iter().map(|(id, _)| *id).collect();
        let subtotal: i64 = c.pedidos.iter().map(|(_, monto)| monto).sum();
        let total = subtotal + subtotal * 21 / 100;
        format!(
            "{} {} saldo {} total {total}",
            c.marcador,
            ids.join(","),
            c.saldo
        )
    }

    /// `cuenta` a la vista con lo suyo.
    fn comprobar(&self, cuenta: usize) {
        assert_eq!(self.w.pantalla(), Self::esperado(cuenta));
        assert_eq!(self.m.nav.switch_failure(), None);
    }

    /// Ningún frame ni pago con algo de otra cuenta.
    fn nada_ajeno(&self, cuenta: Option<usize>) {
        for (_, otra) in (CUENTAS.iter().enumerate()).filter(|(i, _)| Some(*i) != cuenta) {
            assert_eq!(self.w.frames_con(otra.marcador), 0, "{:?}", self.w.frames);
            let mut propios = otra.pedidos.iter().map(|(id, _)| *id);
            assert!(
                propios.all(|id| self.w.frames_con(id) == 0),
                "{:?}",
                self.w.frames
            );
            // El saldo cero de C no la distingue de un estado vacío.
            let saldo = format!("saldo {} ", otra.saldo);
            assert!(
                otra.saldo == 0 || self.w.frames_con(&saldo) == 0,
                "{:?}",
                self.w.frames
            );
        }
        let pagos = self.m.pagos.borrow();
        for (quien, total) in pagos.iter() {
            let quien = quien.expect("nadie paga sin entrar");
            assert_eq!(Some(quien), cuenta, "{pagos:?}");
            assert!(
                Self::esperado(quien).ends_with(&format!("total {total}")),
                "{pagos:?}"
            );
        }
    }

    fn abiertas(&self) -> usize {
        self.w.nav.page_instances().len()
    }
}

fn en_cada_entorno(caso: impl Fn(Caso)) {
    for entorno in ENTORNOS {
        caso(Caso::con_a(entorno));
    }
}

// ---------------------------------------------------------------------------
// Matriz de dependencias
// ---------------------------------------------------------------------------

/// Global creado por la prueba a partir del nombre de la cuenta y de un recurso.
#[derive(Clone)]
struct Fuentes {
    dato: Signal<String>,
    recurso: Resource<String, String>,
    lado: Signal<bool>,
    numero: Signal<i64>,
}

/// Lo que «inicio» monta en cada caso de la matriz.
type Vista = Rc<dyn Fn(&mut UiContext<'_>)>;

fn mostrar_senal(texto: &Signal<String>) -> Vista {
    let texto = texto.clone();
    Rc::new(move |ui| {
        let rotulo = ui.text("").mount();
        bind_text(ui.tree_mut(), rotulo.id(), &texto);
    })
}

/// Conserva el `Computed`: sin él, su señal queda con el último valor.
fn mostrar(texto: Computed<String>) -> Vista {
    Rc::new(move |ui| {
        let rotulo = ui.text("").mount();
        bind_text(ui.tree_mut(), rotulo.id(), texto.signal());
    })
}

fn cadena(dato: &Signal<String>, niveles: usize) -> Computed<String> {
    let dato = dato.clone();
    seguir(Computed::new(move || dato.get()), niveles)
}

/// Agrega niveles sobre `ultimo` hasta llegar a `niveles`.
fn seguir(mut ultimo: Computed<String>, niveles: usize) -> Computed<String> {
    for _ in 1..niveles {
        let anterior = ultimo.clone();
        ultimo = Computed::new(move || anterior.get());
    }
    ultimo
}

/// Cambia de A a B con `vista` en «inicio», por las dos vías y en todos los entornos.
/// Todo frame de B debe mostrar `esperado`, sin pasar por ningún otro valor.
fn matriz(esperado: &str, vista: impl Fn(&Fuentes) -> Vista) {
    for (bucle, limite) in ENTORNOS {
        for por_sesion in [true, false] {
            let serie = en_serie();
            let f = Fuentes {
                dato: Signal::new(A.to_owned()),
                recurso: Resource::new(),
                lado: Signal::new(false),
                numero: Signal::new(125_000),
            };
            assert!(f.recurso.start() && f.recurso.resolve(A.to_owned()));
            let vista = vista(&f);
            let limpiar = {
                let f = f.clone();
                move || {
                    f.dato.set(String::new());
                    f.recurso.reset();
                    f.numero.set(0);
                }
            };
            let entrar = {
                let f = f.clone();
                move || {
                    f.dato.set(B.to_owned());
                    assert!(f.recurso.start() && f.recurso.resolve(B.to_owned()));
                    f.lado.set(true);
                    f.numero.set(8_900);
                }
            };
            let (l, e) = (limpiar.clone(), entrar.clone());
            let mut w = Mundo::con_serie(serie, bucle, move |nav| {
                nav.route("inicio", move |ui, _| vista(ui));
                let en_cambio = nav.clone();
                // Procedimiento de 014-B1.1.
                nav.route("cambio", move |_, _| {
                    l();
                    e();
                    en_cambio.reset_to("inicio");
                });
                nav.start("inicio");
            });
            if let Some(n) = limite {
                w.limitar(n);
            }
            if por_sesion {
                assert!(w.nav.switch_session("inicio", limpiar, entrar));
            } else {
                assert!(w.nav.reset_to("cambio"));
            }
            w.frame();
            w.frames.clear();
            w.asentar();
            let caso = format!("{bucle:?} {limite:?} por_sesion={por_sesion}");
            assert_eq!(w.pantalla(), esperado, "{caso}");
            assert!(
                w.frames.iter().all(|f| f.is_empty() || f == esperado),
                "{caso}: {:?}",
                w.frames
            );
            assert_eq!(w.nav.switch_failure(), None, "{caso}");
        }
    }
}

macro_rules! casos_de_dependencias {
    ($($nombre:ident: $esperado:expr, $vista:expr;)*) => {
        $(#[test]
        fn $nombre() {
            matriz($esperado, $vista);
        })*
    };
}

casos_de_dependencias! {
    dep_senal_directa: B, |f| mostrar_senal(&f.dato);
    dep_resource_directo: B, |f| {
        let recurso = f.recurso.clone();
        Rc::new(move |ui| {
            let rotulo = ui.text("").mount();
            bind_with_fn(ui.tree_mut(), rotulo.id(), recurso.state(), |_, _, _| {});
            let texto = Computed::new({
                let recurso = recurso.clone();
                move || recurso.value().unwrap_or_default()
            });
            bind_text(ui.tree_mut(), rotulo.id(), texto.signal());
            ui.scope().on_cleanup(move || drop(texto));
        })
    };
    dep_un_computed: B, |f| mostrar(cadena(&f.dato, 1));
    dep_dos_computed: B, |f| mostrar(cadena(&f.dato, 2));
    dep_cuatro_computed: B, |f| mostrar(cadena(&f.dato, 4));
    dep_ocho_computed: B, |f| mostrar(cadena(&f.dato, 8));
    dep_dieciseis_computed: B, |f| mostrar(cadena(&f.dato, 16));
    dep_treinta_y_dos_computed: B, |f| mostrar(cadena(&f.dato, 32));
    dep_cerca_del_limite: B, |f| mostrar(cadena(&f.dato, 63));
    dep_diamante: "QA_PRIVATE_ACCOUNT_B/QA_PRIVATE_ACCOUNT_B", |f| {
        let (izq, der) = (cadena(&f.dato, 1), cadena(&f.dato, 6));
        mostrar(Computed::new(move || format!("{}/{}", izq.get(), der.get())))
    };
    dep_compartida_por_dos_vistas: "QA_PRIVATE_ACCOUNT_B|QA_PRIVATE_ACCOUNT_B!", |f| {
        let comun = cadena(&f.dato, 3);
        let otra = {
            let comun = comun.clone();
            Computed::new(move || format!("{}!", comun.get()))
        };
        let (una, otra) = (mostrar(comun), mostrar(otra));
        Rc::new(move |ui| { una(ui); otra(ui); })
    };
    dep_que_cambia_entre_cuentas: "der:QA_PRIVATE_ACCOUNT_B", |f| {
        let (f, izq) = (f.clone(), cadena(&f.dato, 2));
        mostrar(seguir(Computed::new(move || if f.lado.get() {
            format!("der:{}", f.recurso.value().unwrap_or_default())
        } else {
            format!("izq:{}", izq.get())
        }), 2))
    };
    dep_que_se_agrega: "QA_PRIVATE_ACCOUNT_B+QA_PRIVATE_ACCOUNT_B", |f| {
        let (f, extra) = (f.clone(), cadena(&f.dato, 4));
        mostrar(Computed::new(move || if f.lado.get() {
            format!("{}+{}", f.dato.get(), extra.get())
        } else {
            f.dato.get()
        }))
    };
    dep_que_desaparece: B, |f| {
        let (f, extra) = (f.clone(), cadena(&f.dato, 4));
        mostrar(Computed::new(move || if f.lado.get() {
            f.dato.get()
        } else {
            format!("{}+{}", f.dato.get(), extra.get())
        }))
    };
    dep_computed_local: B, |f| {
        let dato = f.dato.clone();
        Rc::new(move |ui| {
            let local = cadena(&dato, 4);
            mostrar(local.clone())(ui);
            ui.scope().on_cleanup(move || drop(local));
        })
    };
    dep_local_sobre_global: B, |f| {
        let global = cadena(&f.dato, 4);
        Rc::new(move |ui| {
            let local = cadena(global.signal(), 2);
            mostrar(local.clone())(ui);
            ui.scope().on_cleanup(move || drop(local));
        })
    };
    dep_computed_sensible: B, |f| {
        let sensible = cadena(&f.dato, 3);
        sensible.mark_sensitive();
        mostrar(sensible)
    };
    dep_computed_de_senal_sensible: B, |f| {
        f.dato.mark_sensitive();
        mostrar(cadena(&f.dato, 3))
    };
    dep_importes_y_cantidades: "8900 en 2 cuotas de 4450", |f| {
        let numero = f.numero.clone();
        let cuotas = {
            let numero = numero.clone();
            Computed::new(move || if numero.get() > 10_000 { 10 } else { 2 })
        };
        let cuota = {
            let (numero, cuotas) = (numero.clone(), cuotas.clone());
            Computed::new(move || numero.get() / cuotas.get())
        };
        mostrar(Computed::new(move || {
            format!("{} en {} cuotas de {}", numero.get(), cuotas.get(), cuota.get())
        }))
    };
}

/// Visibilidad: lo que solo se muestra con datos de A no aparece con B.
#[test]
fn dep_binding_de_visibilidad() {
    let vistas = Arc::new(Mutex::new(Vec::new()));
    for (bucle, limite) in ENTORNOS {
        let serie = en_serie();
        let saldo = Signal::new(125_000_i64);
        let rico = {
            let saldo = saldo.clone();
            let mitad = Computed::new(move || saldo.get() / 2);
            Computed::new(move || mitad.get() > 10_000)
        };
        let anotar = Arc::clone(&vistas);
        let mut w = Mundo::con_serie(serie, bucle, move |nav| {
            nav.route("inicio", move |ui, _| {
                let aviso = ui.text("Cliente preferente").mount();
                let anotar = Arc::clone(&anotar);
                let aplicar = move |tree: &mut engine::tree::WidgetTree, id, si: &bool| {
                    let mut estilo = tree.style(id).clone();
                    estilo.display = if *si { Display::Flex } else { Display::None };
                    tree.set_style(id, estilo);
                    anotar.lock().unwrap().push(*si);
                };
                aplicar(ui.tree_mut(), aviso.id(), &rico.get());
                bind_with_fn(ui.tree_mut(), aviso.id(), rico.signal(), aplicar);
            });
            nav.start("inicio");
        });
        if let Some(n) = limite {
            w.limitar(n);
        }
        vistas.lock().unwrap().clear();
        let (sale, llega) = (saldo.clone(), saldo);
        let limpiar = move || {
            sale.set(0);
        };
        assert!(w.nav.switch_session("inicio", limpiar, move || {
            llega.set(8_900);
        }));
        w.asentar();
        assert_eq!(*vistas.lock().unwrap(), [false], "nunca visible con B");
    }
}

/// Un botón habilitado con datos viejos no llega a poder tocarse.
#[test]
fn dep_binding_de_habilitacion_y_accion() {
    en_cada_entorno(|mut c| {
        assert!(c.m.cambiar("inicio", Some(1)));
        c.aplicar();
        c.comprobar(1);
        c.nada_ajeno(Some(1));
        assert!(!c.m.pagos.borrow().is_empty(), "el botón de B funciona");
        // C no tiene pedidos: no hay nada que pagar.
        c.olvidar_frames();
        assert!(c.m.cambiar("inicio", Some(2)));
        c.aplicar();
        c.nada_ajeno(Some(2));
        assert!(c.m.pagos.borrow().is_empty());
    });
}

// ---------------------------------------------------------------------------
// Matriz de cambio de cuenta
// ---------------------------------------------------------------------------

#[test]
fn c01_de_a_a_login() {
    en_cada_entorno(|mut c| {
        assert!(c.m.cambiar("login", None));
        c.aplicar();
        assert_eq!(c.w.pantalla(), "Entrar");
        c.nada_ajeno(None);
        assert_eq!(c.m.texto.get(), "nadie  saldo 0 total 0");
    });
}

#[test]
fn c02_de_a_a_b_directo() {
    en_cada_entorno(|mut c| {
        assert!(c.m.cambiar("inicio", Some(1)));
        c.aplicar();
        c.comprobar(1);
        c.nada_ajeno(Some(1));
        assert_eq!(*c.m.montajes.borrow(), ["inicio"], "se abre una sola vez");
    });
}

#[test]
fn c03_de_a_a_login_y_a_b() {
    en_cada_entorno(|mut c| {
        assert!(c.m.cambiar("login", None));
        c.aplicar();
        c.nada_ajeno(None);
        assert!(c.m.cambiar("inicio", Some(1)));
        c.asentar();
        c.comprobar(1);
        c.nada_ajeno(Some(1));
    });
}

#[test]
fn c04_de_a_a_b_y_de_vuelta() {
    en_cada_entorno(|mut c| {
        for cuenta in [1, 0, 1, 0] {
            assert!(c.m.cambiar("inicio", Some(cuenta)));
            c.aplicar();
            c.comprobar(cuenta);
            c.nada_ajeno(Some(cuenta));
            c.olvidar_frames();
        }
    });
}

#[test]
fn c05_de_a_a_b_a_c() {
    en_cada_entorno(|mut c| {
        for cuenta in [1, 2] {
            assert!(c.m.cambiar("inicio", Some(cuenta)));
            c.aplicar();
            c.comprobar(cuenta);
            c.nada_ajeno(Some(cuenta));
            c.olvidar_frames();
        }
    });
}

/// Sin límite de presupuesto todo ocurre después del mismo frame: el siguiente ya es
/// de B, sin ninguno neutro en el medio.
#[test]
fn c06_en_el_mismo_frame() {
    for bucle in [Bucle::AtiendeAvisos, Bucle::UnDrenajePorFrame] {
        let mut c = Caso::con_a((bucle, None));
        assert!(c.m.cambiar("inicio", Some(1)));
        c.w.frame();
        assert_eq!(c.w.pantalla(), Caso::esperado(1));
        c.w.frames.clear();
        c.asentar();
        assert_eq!(c.w.frames[0], Caso::esperado(1));
        c.nada_ajeno(Some(1));
    }
}

/// Dos cambios antes de pintar: B no llega a entrar.
#[test]
fn c07_dos_cambios_antes_de_pintar() {
    en_cada_entorno(|mut c| {
        assert!(c.m.cambiar("inicio", Some(1)));
        assert!(c.m.cambiar("inicio", Some(2)));
        c.aplicar();
        c.comprobar(2);
        c.nada_ajeno(Some(2));
        assert_eq!(*c.m.montajes.borrow(), ["inicio"]);
    });
}

/// Se ejecutan los `clear` de los dos cambios, en orden, y un solo `enter`.
#[test]
fn c07b_no_se_pierde_ninguna_limpieza() {
    let mut c = Caso::con_a(ENTORNOS[0]);
    let orden = Rc::new(RefCell::new(Vec::new()));
    for n in 1..=3 {
        let (l, e) = (Rc::clone(&orden), Rc::clone(&orden));
        let limpiar = move || l.borrow_mut().push(format!("limpia {n}"));
        let entrar = move || e.borrow_mut().push(format!("entra {n}"));
        assert!(c.m.nav.switch_session("inicio", limpiar, entrar));
    }
    c.asentar();
    assert_eq!(
        *orden.borrow(),
        ["limpia 1", "limpia 2", "limpia 3", "entra 3"]
    );
}

#[test]
fn c08_con_una_carga_pendiente() {
    en_cada_entorno(|mut c| {
        let (tarde, abrir) = c.m.cargar_lenta();
        assert!(c.m.cambiar("inicio", Some(1)));
        c.aplicar();
        assert_eq!(c.w.pantalla(), format!("{B}  saldo 8900 total 0"));
        drop(abrir);
        hasta("termina", || tarde.is_finished());
        c.m.esperar_pedidos();
        c.asentar();
        c.comprobar(1);
        // Mientras llegaban, un total de cero no habilita ningún pago.
        c.nada_ajeno(Some(1));
    });
}

/// Las cuatro tareas del ejecutor siguen ocupadas con lo de A: el cambio no espera a
/// ninguna.
#[test]
fn c09_con_los_workers_ocupados() {
    let mut c = Caso::con_a(ENTORNOS[4]);
    let sesion = c.m.sesion.borrow().clone().unwrap();
    let (avisar, arranco) = mpsc::channel();
    let compuerta = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let ocupadas: Vec<_> = (0..4)
        .map(|_| {
            let (avisar, compuerta) = (avisar.clone(), Arc::clone(&compuerta));
            let r: Resource<String, String> = Resource::new();
            let h = r.load_cancellable_in(&sesion, TaskOptions::default(), move |_| {
                let _ = avisar.send(());
                let abierta = compuerta.0.lock().unwrap();
                let _ = compuerta
                    .1
                    .wait_timeout_while(abierta, TOPE, |abierta| !*abierta);
                Ok(A.to_owned())
            });
            (r, h)
        })
        .collect();
    arranco.recv_timeout(TOPE).expect("al menos una arrancó");
    assert!(c.m.cambiar("inicio", Some(1)));
    c.aplicar();
    c.comprobar(1);
    *compuerta.0.lock().unwrap() = true;
    compuerta.1.notify_all();
    for (r, h) in &ocupadas {
        if let Admission::Accepted(h) | Admission::Replaced(h) = h {
            hasta("termina", || h.is_finished());
        }
        assert_eq!(r.value(), None, "lo de A no se publica");
    }
    c.asentar();
    c.nada_ajeno(Some(1));
}

/// El estado del recurso de A antes de cambiar no importa.
fn con_el_recurso(preparar: impl Fn(&mut Caso)) {
    en_cada_entorno(|mut c| {
        preparar(&mut c);
        c.w.frames.clear();
        assert!(c.m.cambiar("inicio", Some(1)));
        c.aplicar();
        c.comprobar(1);
        c.nada_ajeno(Some(1));
    });
}

#[test]
fn c10_con_un_recurso_vencido() {
    con_el_recurso(|c| {
        let sesion = c.m.sesion.borrow().clone().unwrap();
        let opciones = TaskOptions {
            deadline: Some(Duration::from_millis(1)),
        };
        let admision = c.m.pedidos.load_cancellable_in(&sesion, opciones, |token| {
            hasta("vence", || token.is_cancelled());
            Err("tarde".into())
        });
        let (Admission::Accepted(vencida) | Admission::Replaced(vencida)) = admision else {
            panic!("rechazada");
        };
        hasta("vence", || !c.m.pedidos.is_loading());
        // Vence antes de que la tarea retorne, y hasta entonces conserva su lugar.
        hasta("retorna", || vencida.is_finished());
    });
}

#[test]
fn c11_con_un_recurso_listo() {
    con_el_recurso(|_| {});
}

#[test]
fn c12_con_un_recurso_fallido() {
    con_el_recurso(|c| {
        assert!(c.m.pedidos.start() && c.m.pedidos.fail(format!("{A}: rechazado")));
        c.asentar();
    });
}

#[test]
fn c13_con_un_recurso_cargando() {
    con_el_recurso(|c| {
        assert!(c.m.pedidos.start());
        c.asentar();
    });
}

/// La respuesta de A llega con B adentro, por la carga manual: su vuelo ya no vale.
#[test]
fn c14_respuesta_tardia_de_a() {
    en_cada_entorno(|mut c| {
        let vuelo = c.m.pedidos.start_flight().unwrap();
        assert!(c.m.cambiar("inicio", Some(1)));
        c.aplicar();
        assert!(!vuelo.resolve(pedidos_de(0)));
        c.asentar();
        c.comprobar(1);
        c.nada_ajeno(Some(1));
    });
}

#[test]
fn c15_respuesta_que_ignora_la_cancelacion() {
    en_cada_entorno(|mut c| {
        let (tarde, abrir) = c.m.cargar_lenta();
        assert!(c.m.cambiar("inicio", Some(1)));
        // Responde en pleno cambio, antes de que se abra B.
        c.frame();
        drop(abrir);
        hasta("termina", || tarde.is_finished());
        c.w.frames.clear();
        c.m.pagos.borrow_mut().clear();
        c.asentar();
        c.m.esperar_pedidos();
        c.asentar();
        c.comprobar(1);
        c.nada_ajeno(Some(1));
    });
}

#[test]
fn c16_durante_el_montaje_de_una_pagina() {
    en_cada_entorno(|mut c| {
        c.m.al("montaje", |m| assert!(m.cambiar("inicio", Some(1))));
        c.m.nav.push("clientes");
        c.aplicar();
        c.comprobar(1);
        c.nada_ajeno(Some(1));
        assert_eq!(c.abiertas(), 1);
    });
}

/// Desde el callback de una señal, es decir, en pleno drenaje.
#[test]
fn c17_durante_un_callback() {
    en_cada_entorno(|mut c| {
        let orden = Signal::new(0);
        // `subscribe` exige `Send`: el modelo, que es de este hilo, va aparte.
        thread_local!(static MODELO: RefCell<Option<Modelo>> = const { RefCell::new(None) });
        MODELO.set(Some(c.m.clone()));
        let _s = orden.subscribe(|_| {
            let m = MODELO.take().unwrap();
            assert!(m.cambiar("inicio", Some(1)));
        });
        orden.set(1);
        // El drenaje que lo pide ocurre antes de pintar: ese frame es de A.
        while c.m.cuenta.get() == Some(0) {
            c.frame();
        }
        c.w.frames.clear();
        c.m.pagos
            .borrow_mut()
            .retain(|(quien, _)| *quien == Some(1));
        c.asentar();
        c.comprobar(1);
        c.nada_ajeno(Some(1));
    });
}

#[test]
fn c18_desde_on_cleanup() {
    en_cada_entorno(|mut c| {
        c.m.nav.push("clientes");
        c.asentar();
        c.olvidar_frames();
        c.m.al("cierre", |m| assert!(m.cambiar("inicio", Some(1))));
        assert!(c.m.nav.pop());
        c.aplicar();
        c.comprobar(1);
        c.nada_ajeno(Some(1));
        assert_eq!(c.abiertas(), 1);
    });
}

#[test]
fn c19_durante_una_transicion() {
    en_cada_entorno(|mut c| {
        c.m.nav.transition(10_000.0);
        c.m.nav.push("clientes");
        c.frame();
        assert!(c.w.tree.active_view_transition().is_some());
        assert!(c.m.cambiar("inicio", Some(1)));
        c.aplicar();
        assert!(c.w.tree.active_view_transition().is_none());
        c.comprobar(1);
        c.nada_ajeno(Some(1));
    });
}

#[test]
fn c20_con_paginas_privadas_debajo() {
    en_cada_entorno(|mut c| {
        for ruta in ["clientes", "cliente", "pedidos"] {
            c.m.nav.push(ruta);
        }
        c.asentar();
        assert_eq!(c.abiertas(), 4);
        c.olvidar_frames();
        assert!(c.m.cambiar("inicio", Some(1)));
        c.aplicar();
        c.comprobar(1);
        c.nada_ajeno(Some(1));
        assert_eq!((c.abiertas(), c.m.nav.pop()), (1, false));
    });
}

/// Con un `reset_to` esperando: el cambio de cuenta manda y no se pierde.
#[test]
fn c21_con_reset_to_pendiente() {
    en_cada_entorno(|mut c| {
        assert!(c.m.nav.reset_to("login"));
        assert!(c.m.cambiar("inicio", Some(1)));
        c.aplicar();
        c.comprobar(1);
        c.nada_ajeno(Some(1));
        assert_eq!(*c.m.montajes.borrow(), ["inicio"]);
    });
}

/// Y al revés: el `reset_to` posterior cambia el destino, limpia igual y nadie entra.
#[test]
fn c21b_reset_to_despues_del_cambio() {
    en_cada_entorno(|mut c| {
        assert!(c.m.cambiar("inicio", Some(1)));
        assert!(c.m.nav.reset_to("login"));
        c.aplicar();
        assert_eq!(
            (c.w.pantalla().as_str(), c.m.cuenta.get()),
            ("Entrar", None)
        );
        c.nada_ajeno(None);
    });
}

#[test]
fn c22_logout_repetido() {
    en_cada_entorno(|mut c| {
        for _ in 0..5 {
            assert!(c.m.cambiar("login", None));
        }
        c.aplicar();
        assert!(c.m.cambiar("login", None));
        c.asentar();
        assert_eq!(c.w.pantalla(), "Entrar");
        assert_eq!(*c.m.montajes.borrow(), ["login", "login"]);
        c.nada_ajeno(None);
    });
}

#[test]
fn c23_a_una_cuenta_sin_datos() {
    en_cada_entorno(|mut c| {
        assert!(c.m.cambiar("inicio", Some(2)));
        c.aplicar();
        c.comprobar(2);
        c.nada_ajeno(Some(2));
    });
}

/// El fallo llega mientras el cambio espera.
#[test]
fn c24_durante_un_error_de_red() {
    en_cada_entorno(|mut c| {
        let vuelo = c.m.pedidos.start_flight().unwrap();
        assert!(c.m.cambiar("inicio", Some(1)));
        c.frame();
        assert!(!vuelo.fail(format!("{A}: sin red")));
        c.w.frames.clear();
        c.m.pagos.borrow_mut().clear();
        c.asentar();
        c.comprobar(1);
        c.nada_ajeno(Some(1));
    });
}

/// Un efecto entra en pánico durante el cambio: se contiene y el cambio termina.
#[test]
fn c25_despues_de_un_panico_contenido() {
    en_cada_entorno(|mut c| {
        let cuenta = c.m.cuenta.clone();
        let efecto = Effect::new(move || {
            assert!(cuenta.get().is_some(), "pánico de prueba");
        });
        assert!(c.m.cambiar("inicio", Some(1)));
        c.aplicar();
        c.comprobar(1);
        c.nada_ajeno(Some(1));
        drop(efecto);
    });
}

/// El buscador escrito por A no filtra la lista de B.
#[test]
fn c26_con_un_formulario_a_medias() {
    en_cada_entorno(|mut c| {
        c.m.busqueda.set("A-001-bis".into());
        c.asentar();
        assert!(c.w.pantalla().contains(" A-001-bis saldo"));
        c.olvidar_frames();
        assert!(c.m.cambiar("inicio", Some(1)));
        c.aplicar();
        c.comprobar(1);
        c.nada_ajeno(Some(1));
    });
}

/// La respuesta de B llega a la vez que se abre su página.
#[test]
fn c29_con_una_respuesta_simultanea() {
    en_cada_entorno(|mut c| {
        let (sale, llega) = (c.m.clone(), c.m.clone());
        let hilo = Rc::new(RefCell::new(None));
        let guardar = Rc::clone(&hilo);
        let cambio = c.m.nav.switch_session(
            "inicio",
            move || sale.limpiar(),
            move || {
                llega.cuenta.set(Some(1));
                llega.saldo.set(CUENTAS[1].saldo);
                let vuelo = llega.pedidos.start_flight().unwrap();
                *guardar.borrow_mut() =
                    Some(std::thread::spawn(move || vuelo.resolve(pedidos_de(1))));
            },
        );
        assert!(cambio);
        c.frame();
        c.w.frames.clear();
        c.m.pagos.borrow_mut().clear();
        c.asentar();
        assert!(hilo.take().unwrap().join().unwrap());
        c.asentar();
        c.comprobar(1);
        c.nada_ajeno(Some(1));
    });
}

// ---------------------------------------------------------------------------
// Restauración
// ---------------------------------------------------------------------------

/// App con una pila y un borrador guardados por A.
struct Restaurable {
    registro: RestorationRegistry,
    dato: Signal<String>,
    nav: Navigator,
    config: engine::EngineConfig,
    tree: engine::tree::WidgetTree,
}

impl Restaurable {
    fn nueva(config: Config, captura: Option<&[u8]>) -> Self {
        let registro = RestorationRegistry::new(config);
        if let Some(captura) = captura {
            let cargada = registro.load_bytes(captura);
            assert_eq!(cargada.is_err(), registro.awaits_owner());
        }
        let (nav, dato) = (Navigator::new(), Signal::new(A.to_owned()));
        for ruta in ["inicio", "clientes"] {
            let dato = dato.clone();
            nav.route(ruta, move |ui, _| {
                let borrador = Signal::new(String::new());
                let guardado = ui::restore::value(ui, "borrador", &borrador);
                if dato.get() == A && borrador.get().is_empty() {
                    borrador.set("borrador de Ana".into());
                }
                let rotulo = ui.text("").mount();
                let dato = dato.clone();
                let texto = Computed::new(move || format!("{} {}", dato.get(), borrador.get()));
                bind_text(ui.tree_mut(), rotulo.id(), texto.signal());
                ui.scope().on_cleanup(move || drop((texto, guardado)));
            });
        }
        nav.start("inicio");
        let app = App::new("Cuentas").navigator(nav.clone());
        let mut config = ui::app::config(app.restoration(registro.clone()));
        let mut tree = engine::tree::WidgetTree::new();
        config.build_ui.take().unwrap()(&mut tree);
        Self {
            registro,
            dato,
            nav,
            config,
            tree,
        }
    }

    fn frames(&mut self, n: usize) {
        let runtime = engine::state::StateRuntime::new();
        for _ in 0..n {
            engine::state::drain_ui(&runtime, &mut self.tree);
            let info = engine::config::FrameInfo::default();
            self.config.on_frame.as_mut().unwrap()(&mut self.tree, info);
        }
    }

    /// Lo que guardaría la plataforma con A adentro y dos páginas abiertas.
    fn captura_de_a() -> Vec<u8> {
        let mut app = Self::nueva(Config::new("qa").owner("A"), None);
        app.frames(5);
        app.nav.push("clientes");
        app.frames(5);
        app.registro.save_bytes().unwrap()
    }

    fn entrar_b(&self) {
        let (sale, llega, registro) = (self.dato.clone(), self.dato.clone(), self.registro.clone());
        let limpiar = move || {
            sale.set(String::new());
        };
        let entrar = move || {
            registro.change_owner("B");
            llega.set(B.to_owned());
        };
        assert!(self.nav.switch_session("inicio", limpiar, entrar));
    }

    fn solo_b(&self) {
        assert_eq!(self.nav.stack().get(), ["inicio"], "la pila de A no vuelve");
        let mut textos = Vec::new();
        let raiz = self.tree.root().unwrap();
        let mut faltan = vec![raiz];
        while let Some(id) = faltan.pop() {
            if let engine::tree::Paint::Text { content, .. } = self.tree.paint(id) {
                textos.push(content.clone());
            }
            faltan.extend(self.tree.children(id));
        }
        assert_eq!(textos, [format!("{B} ")], "tampoco su borrador");
    }
}

/// La pila y el borrador de A se restauraron; B entra antes o después de verlos.
#[test]
fn c27_con_datos_restaurados() {
    let _serie = en_serie();
    let captura = Restaurable::captura_de_a();
    for frames_de_a in [0, 5] {
        let mut app = Restaurable::nueva(Config::new("qa").owner("A"), Some(&captura));
        app.frames(frames_de_a);
        assert_eq!(app.nav.stack().get(), ["inicio", "clientes"]);
        app.entrar_b();
        app.frames(10);
        app.solo_b();
    }
}

/// La app arrancó sin saber de quién es lo guardado, y entra B. Confirmar después al
/// dueño anterior no trae nada.
#[test]
fn c28_antes_de_confirmar_al_dueno() {
    let _serie = en_serie();
    let captura = Restaurable::captura_de_a();
    let mut app = Restaurable::nueva(Config::new("qa").await_owner(), Some(&captura));
    app.frames(3);
    app.entrar_b();
    app.frames(10);
    app.solo_b();
    app.registro.confirm_owner("A");
    app.frames(10);
    assert_eq!(app.nav.stack().get(), ["inicio"]);
}

// ---------------------------------------------------------------------------
// Efectos
// ---------------------------------------------------------------------------

/// Con efectos pendientes de A y uno que guarda el total de quien esté adentro: nunca
/// se escribe lo de una cuenta bajo otra, y no se repite ninguna escritura.
#[test]
fn c30_ningun_efecto_guarda_lo_de_a_bajo_b() {
    en_cada_entorno(|mut c| {
        let disco = Arc::new(Mutex::new(Vec::new()));
        // Se suscribe al derivado más profundo y a la identidad: el peor orden.
        let efecto = {
            let (cuenta, total, disco) =
                (c.m.cuenta.clone(), c.m.total.clone(), Arc::clone(&disco));
            Effect::new(move || {
                if let Some(cuenta) = cuenta.get() {
                    disco.lock().unwrap().push((cuenta, total.get()));
                }
            })
        };
        c.m.saldo.set(124_000);
        for cuenta in [1, 2, 0] {
            assert!(c.m.cambiar("inicio", Some(cuenta)));
            c.asentar();
        }
        let total = |cuenta| {
            let texto = Caso::esperado(cuenta);
            texto.rsplit(' ').next().unwrap().parse::<i64>().unwrap()
        };
        let disco = disco.lock().unwrap();
        for (cuenta, escrito) in disco.iter() {
            // Cero: entró y sus pedidos todavía no se habían propagado.
            assert!(*escrito == total(*cuenta) || *escrito == 0, "{disco:?}");
        }
        let veces = |cuenta| {
            disco
                .iter()
                .filter(|e| **e == (cuenta, total(cuenta)))
                .count()
        };
        assert_eq!((veces(1), veces(0)), (1, 2), "{disco:?}");
        drop(efecto);
    });
}

/// Contadores de operaciones de negocio: cada una exactamente una vez por cambio.
#[test]
fn e02_ninguna_operacion_se_duplica() {
    en_cada_entorno(|mut c| {
        #[derive(Default)]
        struct Contadores {
            http: AtomicUsize,
            entradas: Cell<usize>,
            cierres: Cell<usize>,
        }
        let n = Rc::new(Contadores::default());
        for vuelta in 1..=3 {
            let (sale, llega) = (c.m.clone(), c.m.clone());
            let (al_salir, al_entrar) = (Rc::clone(&n), Rc::clone(&n));
            let cuenta = vuelta % 2;
            let cambio = c.m.nav.switch_session(
                "inicio",
                move || {
                    al_salir.cierres.set(al_salir.cierres.get() + 1);
                    sale.limpiar();
                },
                move || {
                    al_entrar.entradas.set(al_entrar.entradas.get() + 1);
                    al_entrar.http.fetch_add(1, Ordering::SeqCst);
                    llega.entrar(cuenta);
                },
            );
            assert!(cambio);
            c.asentar();
            let hechas = (
                n.http.load(Ordering::SeqCst),
                n.entradas.get(),
                n.cierres.get(),
            );
            assert_eq!(hechas, (vuelta, vuelta, vuelta));
            assert_eq!(
                c.m.montajes.borrow().len(),
                vuelta,
                "una pantalla por cambio"
            );
        }
    });
}

/// Un efecto que dispara un pedido por cada identidad nueva lo hace una vez.
#[test]
fn e03_un_efecto_corre_una_vez_por_cambio() {
    en_cada_entorno(|mut c| {
        let pedidas = Arc::new(Mutex::new(Vec::new()));
        let efecto = {
            let (cuenta, pedidas) = (c.m.cuenta.clone(), Arc::clone(&pedidas));
            Effect::new(move || pedidas.lock().unwrap().push(cuenta.get()))
        };
        assert!(c.m.cambiar("inicio", Some(1)));
        c.asentar();
        assert_eq!(*pedidas.lock().unwrap(), [Some(0), None, Some(1)]);
        drop(efecto);
    });
}

// ---------------------------------------------------------------------------
// Bloqueos y fallos
// ---------------------------------------------------------------------------

/// Un ciclo entre dos efectos: la cuenta nueva no se abre, la app sigue viva y, sin
/// el ciclo, el cambio siguiente funciona.
#[test]
fn b01_un_ciclo_no_abre_la_cuenta_y_la_app_se_recupera() {
    en_cada_entorno(|mut c| {
        let (x, y) = (Signal::new(0_i64), Signal::new(0_i64));
        let (cuenta, x1, y1) = (c.m.cuenta.clone(), x.clone(), y.clone());
        let ida = Effect::new(move || {
            let v = x1.get();
            // Solo gira sin nadie adentro: aparece al limpiar.
            if cuenta.get().is_none() {
                y1.set(v + 1);
            }
        });
        let vuelta = Effect::new(move || {
            let v = y.get();
            if v > 0 {
                x.set(v + 1);
            }
        });
        assert!(c.m.cambiar("inicio", Some(1)));
        c.aplicar();
        assert_eq!(c.m.nav.switch_failure(), Some(SwitchFailure::NotConverged));
        assert_eq!(
            (c.w.pantalla().as_str(), c.m.cuenta.get()),
            ("Entrar", None)
        );
        c.nada_ajeno(None);
        ida.dispose();
        vuelta.dispose();
        drop((ida, vuelta));
        assert!(c.m.cambiar("inicio", Some(1)));
        c.asentar();
        c.comprobar(1);
        c.nada_ajeno(Some(1));
    });
}

/// Una cadena más larga que el límite de saltos nunca muestra lo de A, tampoco en un
/// segundo intento en el que nada vuelve a propagarse.
#[test]
fn b02_una_cadena_demasiado_larga_no_abre_la_cuenta() {
    for (bucle, limite) in ENTORNOS {
        let serie = en_serie();
        let dato = Signal::new(A.to_owned());
        let larga = cadena(&dato, 70);
        let vista = mostrar(larga.clone());
        let mut w = Mundo::con_serie(serie, bucle, move |nav| {
            nav.route("inicio", move |ui, _| vista(ui));
            nav.route("login", |ui, _| {
                let _ = ui.text("Entrar").mount();
            });
            nav.start("login");
        });
        if let Some(n) = limite {
            w.limitar(n);
        }
        for _ in 0..3 {
            let (sale, llega) = (dato.clone(), dato.clone());
            let limpiar = move || {
                sale.set(String::new());
            };
            assert!(w.nav.switch_session("inicio", limpiar, move || {
                llega.set(B.into());
            }));
            w.asentar();
            assert_eq!(w.nav.switch_failure(), Some(SwitchFailure::NotConverged));
            assert_eq!((w.pantalla().as_str(), w.frames_con(A)), ("Entrar", 0));
        }
        drop(larga);
    }
}

/// 1000 señales modificadas en cada frame, con el presupuesto de siempre (1024
/// entregas). Lo que ya estaba en la cola se espera una vez; lo nuevo, nunca.
#[test]
fn b03_mil_senales_que_no_paran() {
    let mut c = Caso::con_a((Bucle::UnDrenajePorFrame, Some(1_024)));
    let ruido: Vec<Signal<usize>> = (0..1_000).map(|_| Signal::new(0)).collect();
    let _s: Vec<_> = ruido.iter().map(|s| s.subscribe(|_| {})).collect();
    let publicar = |n: usize| {
        for s in &ruido {
            s.set(n);
        }
    };
    publicar(1);
    assert!(c.m.cambiar("inicio", Some(1)));
    c.frame();
    c.w.frames.clear();
    c.m.pagos.borrow_mut().clear();
    let mut frames = 0;
    while c.w.pantalla() != Caso::esperado(1) {
        frames += 1;
        publicar(frames + 1);
        c.frame();
        assert!(frames < 10, "el ruido demora el cambio");
    }
    c.nada_ajeno(Some(1));
}

/// Un hilo que publica sin pausa durante todo el cambio.
#[test]
fn b04_un_worker_que_publica_permanentemente() {
    for entorno in [ENTORNOS[3], ENTORNOS[4]] {
        let mut c = Caso::con_a(entorno);
        let (ruido, seguir) = (Signal::new(0_u64), Arc::new(AtomicBool::new(true)));
        let eco = {
            let ruido = ruido.clone();
            Computed::new(move || ruido.get() + 1)
        };
        let hilo = std::thread::spawn({
            let seguir = Arc::clone(&seguir);
            move || {
                while seguir.load(Ordering::SeqCst) {
                    ruido.update(|n| *n += 1);
                }
            }
        });
        for cuenta in [1, 2, 0, 1] {
            assert!(c.m.cambiar("inicio", Some(cuenta)));
            c.frame();
            c.w.frames.clear();
            c.m.pagos.borrow_mut().clear();
            let mut frames = 0;
            while c.w.pantalla() != Caso::esperado(cuenta) {
                c.frame();
                frames += 1;
                assert!(frames < 200, "no termina: {:?}", c.w.pantalla());
            }
            c.nada_ajeno(Some(cuenta));
        }
        seguir.store(false, Ordering::SeqCst);
        hilo.join().unwrap();
        c.asentar();
        drop(eco);
    }
}

/// Un callback lento gasta el presupuesto de tiempo: hay frames neutros, no bloqueo.
#[test]
fn b05_un_callback_lento() {
    let mut c = Caso::con_a((Bucle::UnDrenajePorFrame, None));
    c.w.runtime.set_drain_budget(engine::state::DrainBudget {
        max_invocations: None,
        max_duration: Some(Duration::ZERO),
    });
    assert!(c.m.cambiar("inicio", Some(1)));
    c.frame();
    assert_eq!(c.w.pantalla(), "", "neutra mientras se propaga");
    c.w.frames.clear();
    c.m.pagos.borrow_mut().clear();
    assert!(c.asentar() > 3);
    assert!(c.w.frames.iter().any(String::is_empty));
    c.comprobar(1);
    c.nada_ajeno(Some(1));
}

/// El `Drop` de los datos de A tarda: el cambio no depende de él.
#[test]
fn b06_un_destructor_lento() {
    #[derive(Clone, PartialEq)]
    struct Pesado(Arc<Freno>);
    struct Freno(Mutex<Option<mpsc::Receiver<()>>>);
    impl PartialEq for Freno {
        fn eq(&self, otro: &Self) -> bool {
            std::ptr::eq(self, otro)
        }
    }
    impl Drop for Freno {
        fn drop(&mut self) {
            if let Some(compuerta) = self.0.lock().unwrap().take() {
                let _ = compuerta.recv_timeout(TOPE);
            }
        }
    }
    let mut c = Caso::con_a(ENTORNOS[4]);
    let (abrir, compuerta) = mpsc::channel();
    let pesado: Resource<Pesado, String> = Resource::new();
    let sesion = c.m.sesion.borrow().clone().unwrap();
    let (arranco, espera) = mpsc::channel();
    let (soltar, seguir) = mpsc::channel::<()>();
    let _ = pesado.load_cancellable_in(&sesion, TaskOptions::default(), move |_| {
        let dato = Pesado(Arc::new(Freno(Mutex::new(Some(compuerta)))));
        let _ = arranco.send(());
        let _ = seguir.recv_timeout(TOPE);
        Ok(dato)
    });
    espera.recv_timeout(TOPE).unwrap();
    // Llega tarde: lo destruye el worker, que queda retenido.
    let (sale, llega, viejo) = (c.m.clone(), c.m.clone(), pesado.clone());
    let limpiar = move || {
        sale.limpiar();
        viejo.reset();
    };
    assert!(
        c.m.nav
            .switch_session("inicio", limpiar, move || llega.entrar(1))
    );
    c.frame();
    drop(soltar);
    c.w.frames.clear();
    c.m.pagos.borrow_mut().clear();
    c.asentar();
    c.comprobar(1);
    c.nada_ajeno(Some(1));
    drop(abrir);
}

/// Computed global que otro hilo puede dejar a mitad de una evaluación.
fn evaluacion_detenida(
    m: &Modelo,
) -> (
    Computed<i64>,
    mpsc::Sender<()>,
    impl FnOnce() -> i64 + use<>,
) {
    let ((avisar, arranco), (abrir, compuerta)) = (mpsc::channel(), mpsc::channel::<()>());
    let frenar = Arc::new(AtomicBool::new(false));
    let (saldo, freno, compuerta) = (m.saldo.clone(), Arc::clone(&frenar), Mutex::new(compuerta));
    let lento = Computed::new(move || {
        let v = saldo.get();
        if freno.swap(false, Ordering::SeqCst) {
            let _ = avisar.send(());
            let _ = compuerta.lock().unwrap().recv_timeout(TOPE);
        }
        v
    });
    frenar.store(true, Ordering::SeqCst);
    let otro = lento.clone();
    let hilo = std::thread::spawn(move || otro.refresh());
    arranco.recv_timeout(TOPE).unwrap();
    (lento, abrir, move || hilo.join().unwrap())
}

/// Otro hilo evalúa con lo de A. La app espera sin pedir frames y se despierta sola.
#[test]
fn b07_una_evaluacion_concurrente_se_espera_sin_sondeo() {
    let mut c = Caso::con_a(ENTORNOS[3]);
    let (lento, abrir, terminar) = evaluacion_detenida(&c.m);
    assert!(c.m.cambiar("inicio", Some(1)));
    let despertares = c.w.tree.pending_wakes();
    c.aplicar();
    assert_eq!(c.w.pantalla(), "", "neutra mientras espera");
    assert!(!c.frame(), "no pide frames");
    assert_eq!(
        c.w.tree.pending_wakes(),
        despertares + 1,
        "el plazo, una vez"
    );
    drop(abrir);
    terminar();
    c.w.esperar_aviso();
    c.asentar();
    // Una espera por cada paso, y la segunda ya no encuentra a nadie evaluando.
    c.comprobar(1);
    c.nada_ajeno(Some(1));
    assert_eq!(
        (lento.get(), c.w.tree.pending_wakes()),
        (8_900, despertares)
    );
}

/// Si no termina nunca, al cumplirse el plazo la app vuelve a la ruta inicial.
#[test]
fn b08_una_evaluacion_colgada_no_deja_la_app_sin_paginas() {
    let mut c = Caso::con_a(ENTORNOS[3]);
    let (lento, abrir, terminar) = evaluacion_detenida(&c.m);
    c.m.nav.set_evaluation_limit(Duration::ZERO);
    assert!(c.m.cambiar("inicio", Some(1)));
    c.aplicar();
    c.asentar();
    assert_eq!(
        c.m.nav.switch_failure(),
        Some(SwitchFailure::EvaluationStuck)
    );
    assert_eq!(
        (c.w.pantalla().as_str(), c.m.cuenta.get()),
        ("Entrar", None)
    );
    drop(abrir);
    terminar();
    assert!(c.m.cambiar("inicio", Some(1)));
    c.asentar();
    c.comprobar(1);
    c.nada_ajeno(Some(1));
    assert_eq!(lento.get(), 8_900);
}

/// Un `Computed` detenido por un pánico guarda para siempre lo de A.
#[test]
fn b09_un_computed_detenido_no_deja_entrar_a_b() {
    en_cada_entorno(|mut c| {
        let saldo = c.m.saldo.clone();
        let fragil = Computed::new(move || {
            let v = saldo.get();
            assert!(v != 0, "pánico de prueba");
            v
        });
        for _ in 0..2 {
            assert!(c.m.cambiar("inicio", Some(1)));
            c.aplicar();
            assert_eq!(
                c.m.nav.switch_failure(),
                Some(SwitchFailure::StoppedComputed)
            );
            assert_eq!(
                (c.w.pantalla().as_str(), c.m.cuenta.get()),
                ("Entrar", None)
            );
            c.nada_ajeno(None);
        }
        assert_eq!(fragil.get(), 125_000, "lo de A sigue en memoria");
        drop(fragil);
        assert!(c.m.cambiar("inicio", Some(1)));
        c.asentar();
        c.comprobar(1);
    });
}

/// Un pánico en `clear` o en `enter`: quien aloja la app lo ve, y si sigue viva no
/// abre la cuenta.
#[test]
fn b10_un_panico_en_las_acciones_de_la_app() {
    for en_limpiar in [true, false] {
        en_cada_entorno(|mut c| {
            let (sale, llega) = (c.m.clone(), c.m.clone());
            let cambio = c.m.nav.switch_session(
                "inicio",
                move || {
                    sale.limpiar();
                    assert!(!en_limpiar, "pánico de prueba");
                },
                move || {
                    llega.cuenta.set(Some(1));
                    panic!("pánico de prueba");
                },
            );
            assert!(cambio);
            let salida = catch_unwind(AssertUnwindSafe(|| c.asentar()));
            assert!(salida.is_err());
            c.w.frames.clear();
            c.asentar();
            assert_eq!(c.m.nav.switch_failure(), Some(SwitchFailure::Panicked));
            assert_eq!(c.w.pantalla(), "Entrar");
            assert_eq!(c.w.frames_con(A), 0);
            assert!(c.m.cambiar("inicio", Some(1)));
            c.asentar();
            c.comprobar(1);
        });
    }
}

/// Sin ruta inicial no hay adónde volver: la app queda sin páginas, no con las de A.
#[test]
fn b11_sin_ruta_inicial_el_fallo_deja_la_pantalla_vacia() {
    let mut w = Mundo::nuevo(ENTORNOS[0].0, |nav| {
        nav.route("inicio", |ui, _| {
            let _ = ui.text(A).mount();
        });
        nav.push("inicio");
    });
    assert_eq!(w.pantalla(), A);
    let cambio = w
        .nav
        .switch_session("inicio", || panic!("pánico de prueba"), || {});
    assert!(cambio);
    assert!(catch_unwind(AssertUnwindSafe(|| w.asentar())).is_err());
    w.asentar();
    assert_eq!((w.pantalla().as_str(), w.nav.current()), ("", None));
    assert_eq!(w.nav.switch_failure(), Some(SwitchFailure::Panicked));
}

/// Una fuente que cambia mientras se la evalúa, en cada pasada.
#[test]
fn b12_una_fuente_que_cambia_durante_la_evaluacion() {
    en_cada_entorno(|mut c| {
        let contador = Signal::new(0_i64);
        let escribe = contador.clone();
        let (saldo, veces) = (c.m.saldo.clone(), Arc::new(AtomicUsize::new(0)));
        let raro = {
            let veces = Arc::clone(&veces);
            Computed::new(move || {
                let v = saldo.get();
                // Se escribe a sí mismo dos veces por cambio y después converge.
                if veces.fetch_add(1, Ordering::SeqCst) % 3 != 2 {
                    escribe.update(|n| *n += 1);
                }
                let _ = contador.get();
                v
            })
        };
        assert!(c.m.cambiar("inicio", Some(1)));
        c.aplicar();
        c.comprobar(1);
        c.nada_ajeno(Some(1));
        assert_eq!(raro.get(), 8_900);
    });
}

/// En reposo no se pide ningún frame ni queda ningún despertar.
#[test]
fn b13_en_reposo_no_hay_trabajo() {
    en_cada_entorno(|mut c| {
        assert!(c.m.cambiar("inicio", Some(1)));
        c.asentar();
        assert!(!c.w.frame());
        assert!(!c.w.runtime.has_pending());
        assert_eq!(c.w.tree.pending_wakes(), 0);
    });
}

/// Durante la espera la app sigue atendiendo la entrada: Escape se consume y no
/// rompe el cambio.
#[test]
fn b14_la_entrada_se_atiende_durante_el_cambio() {
    use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers};
    let mut c = Caso::con_a((Bucle::UnDrenajePorFrame, Some(1)));
    let escuchadas = Rc::new(Cell::new(0));
    let raiz = c.w.tree.root().unwrap();
    let contar = Rc::clone(&escuchadas);
    c.w.tree.add_key_listener(
        raiz,
        Box::new(move |_, _: &KeyInfo, _| contar.set(contar.get() + 1)),
    );
    assert!(c.m.cambiar("inicio", Some(1)));
    c.frame();
    c.w.frames.clear();
    c.m.pagos.borrow_mut().clear();
    let mut teclas = 0;
    while c.w.pantalla() != Caso::esperado(1) {
        let tecla = KeyInfo {
            key: EngineKey::Escape,
            text: None,
            modifiers: KeyModifiers::default(),
        };
        let _ = c.w.tree.invoke_on_key(raiz, &tecla);
        teclas += 1;
        c.frame();
    }
    assert!(teclas > 3, "{teclas}");
    assert_eq!(escuchadas.get(), teclas);
    c.nada_ajeno(Some(1));
}

/// La app se cierra a mitad de un cambio.
#[test]
fn b15_cerrar_la_app_durante_el_cambio() {
    let mut c = Caso::con_a((Bucle::UnDrenajePorFrame, Some(1)));
    assert!(c.m.cambiar("inicio", Some(1)));
    c.frame();
    assert_eq!(c.w.pantalla(), "");
    c.w.tree = engine::tree::WidgetTree::new();
    assert_eq!(c.m.nav.current(), None);
    assert!(!c.m.cambiar("inicio", Some(1)), "ya no hay app");
}

#[test]
fn b16_una_ruta_desconocida_no_toca_nada() {
    let mut c = Caso::con_a(ENTORNOS[0]);
    assert!(!c.m.cambiar("no existe", Some(1)));
    c.asentar();
    c.comprobar(0);
}

/// Lo que se pida navegar durante el cambio se descarta: podría venir de A.
#[test]
fn b17_la_navegacion_pedida_durante_el_cambio_se_descarta() {
    en_cada_entorno(|mut c| {
        assert!(c.m.cambiar("inicio", Some(1)));
        c.m.nav.push("clientes");
        c.frame();
        c.m.nav.push("pedidos");
        c.asentar();
        assert!(c.abiertas() <= 2);
        let montajes = c.m.montajes.borrow().clone();
        assert_eq!(montajes[0], "inicio", "{montajes:?}");
        assert!(!montajes.contains(&"clientes".to_owned()));
    });
}

// ---------------------------------------------------------------------------
// API anterior
// ---------------------------------------------------------------------------

/// `reset_to` espera a los derivados, así que el procedimiento anterior tampoco pinta
/// nada ajeno. No separa la salida de la entrada: un efecto todavía puede ver la
/// cuenta nueva con un derivado de la anterior.
#[test]
fn v01_reset_to_protege_los_frames_pero_no_los_efectos() {
    let serie = en_serie();
    let cuenta = Signal::new(0_usize);
    let total = {
        let cuenta = cuenta.clone();
        let saldo = Computed::new(move || CUENTAS[cuenta.get()].saldo);
        Computed::new(move || saldo.get())
    };
    let vistos = Arc::new(Mutex::new(Vec::new()));
    let efecto = {
        let (cuenta, total, vistos) = (cuenta.clone(), total.clone(), Arc::clone(&vistos));
        Effect::new(move || vistos.lock().unwrap().push((cuenta.get(), total.get())))
    };
    let visible = total.clone();
    let texto = Computed::new(move || visible.get().to_string());
    let mut w = Mundo::con_serie(serie, Bucle::UnDrenajePorFrame, move |nav| {
        let vista = mostrar(texto);
        nav.route("inicio", move |ui, _| vista(ui));
        nav.start("inicio");
    });
    cuenta.set(1);
    w.nav.reset_to("inicio");
    w.frame();
    w.frames.clear();
    w.asentar();
    assert!(w.frames.iter().all(|f| f == "8900"), "{:?}", w.frames);
    assert!(vistos.lock().unwrap().contains(&(1, 125_000)));
    drop(efecto);
}

/// Un `reset_to` que llega mientras otro espera cubre también lo escrito en el medio.
#[test]
fn v05_reset_to_durante_la_espera_de_otro() {
    let serie = en_serie();
    let dato = Signal::new(A.to_owned());
    let vista = mostrar(cadena(&dato, 4));
    let mut w = Mundo::con_serie(serie, Bucle::UnDrenajePorFrame, move |nav| {
        nav.route("inicio", move |ui, _| vista(ui));
        nav.route("login", |ui, _| {
            let _ = ui.text("Entrar").mount();
        });
        nav.start("inicio");
    });
    w.limitar(1);
    dato.set("en el medio".to_owned());
    assert!(w.nav.reset_to("login"));
    w.frame();
    assert_eq!(w.nav.current(), None, "espera");
    dato.set(B.to_owned());
    assert!(w.nav.reset_to("inicio"));
    w.frame();
    w.frames.clear();
    w.asentar();
    assert_eq!(w.pantalla(), B);
    assert_eq!(w.frames_con("en el medio") + w.frames_con(A), 0);
}

/// `replace` y `push` no son un cambio de cuenta: montan en el acto y pueden mostrar
/// lo anterior un frame por nivel.
#[test]
fn v02_replace_y_push_no_esperan() {
    for con_push in [false, true] {
        let serie = en_serie();
        let dato = Signal::new(A.to_owned());
        let vista = mostrar(cadena(&dato, 4));
        let mut w = Mundo::con_serie(serie, Bucle::UnDrenajePorFrame, move |nav| {
            nav.route("inicio", move |ui, _| vista(ui));
            nav.start("inicio");
        });
        dato.set(B.to_owned());
        if con_push {
            w.nav.push("inicio");
        } else {
            w.nav.replace("inicio");
        }
        w.frame();
        w.frames.clear();
        w.asentar();
        assert_eq!(w.frames_con(A), 3);
        assert!(w.pantalla().ends_with(B));
    }
}

/// Con algo que no converge, `reset_to` abre igual: una app existente no se queda sin
/// su pantalla de ingreso.
#[test]
fn v03_reset_to_abre_aunque_no_converja() {
    let serie = en_serie();
    let dato = Signal::new(A.to_owned());
    let larga = cadena(&dato, 70);
    let mut w = Mundo::con_serie(serie, Bucle::AtiendeAvisos, |nav| {
        nav.route("login", |ui, _| {
            let _ = ui.text("Entrar").mount();
        });
        nav.start("login");
    });
    dato.set(B.to_owned());
    assert!(w.nav.reset_to("login"));
    w.asentar();
    assert_eq!(
        (w.pantalla().as_str(), w.nav.switch_failure()),
        ("Entrar", None)
    );
    drop(larga);
}

/// La misma cuenta: el cambio de cuenta no promete atomicidad entre escrituras
/// independientes. Un derivado de ramas desiguales pasa por un valor mixto.
#[test]
fn v04_dentro_de_una_cuenta_puede_haber_un_valor_mixto() {
    let serie = en_serie();
    let (precio, cantidad) = (Signal::new(100), Signal::new(2));
    let copia = {
        let cantidad = cantidad.clone();
        Computed::new(move || cantidad.get())
    };
    let total = {
        let precio = precio.clone();
        Computed::new(move || (precio.get() * copia.get()).to_string())
    };
    let vista = mostrar(total);
    let mut w = Mundo::con_serie(serie, Bucle::UnDrenajePorFrame, move |nav| {
        nav.route("inicio", move |ui, _| vista(ui));
        nav.start("inicio");
    });
    precio.set(150);
    cantidad.set(3);
    w.asentar();
    assert!(w.frames.contains(&"300".to_owned()), "{:?}", w.frames);
    assert_eq!(w.pantalla(), "450");
}
