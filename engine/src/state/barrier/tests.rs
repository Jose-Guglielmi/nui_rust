//! Pruebas de la barrera de escrituras. Cada una usa un hub propio.

use std::sync::atomic::AtomicUsize;
use std::sync::mpsc;
use std::time::Duration;

use super::*;
use crate::state::binding::{bind_text, drain_ui};
use crate::state::{Computed, Effect, Subscription};
use crate::taffy::Style;
use crate::tree::Paint;

const TOPE: Duration = Duration::from_secs(10);

struct Banco {
    hub: Arc<ReactiveHub>,
    runtime: StateRuntime,
    tree: WidgetTree,
}

impl Banco {
    fn nuevo() -> Self {
        let hub = Arc::new(ReactiveHub::new());
        let runtime = StateRuntime::with_hub(Arc::clone(&hub));
        // Sin límite de tiempo: el resultado no depende de la carga del equipo.
        let banco = Self {
            hub,
            runtime,
            tree: WidgetTree::new(),
        };
        banco.limitar(None);
        banco
    }

    fn limitar(&self, max_invocations: Option<usize>) {
        self.runtime.set_drain_budget(DrainBudget {
            max_invocations,
            max_duration: None,
        });
    }

    fn senal<T: Clone + PartialEq + Send + Sync + 'static>(&self, valor: T) -> Signal<T> {
        Signal::new_in(valor, Arc::clone(&self.hub))
    }

    fn asentar(&mut self, barrera: &Barrier) -> Settling {
        settle_ui(&self.runtime, &mut self.tree, barrera)
    }

    /// Llamadas que hicieron falta para cumplir la barrera.
    fn llamadas(&mut self, barrera: &Barrier) -> usize {
        for hechas in 1..10_000 {
            match self.asentar(barrera) {
                Settling::Settled => return hechas,
                Settling::OutOfBudget => {}
                otro => panic!("no se asienta: {otro:?}"),
            }
        }
        panic!("no termina");
    }

    /// Avisos de despertar desde ahora.
    fn avisos(&self) -> mpsc::Receiver<()> {
        let (envio, avisos) = mpsc::channel();
        self.runtime.set_wake(Arc::new(move || {
            let _ = envio.send(());
        }));
        avisos
    }
}

/// `niveles` computed, cada uno lee al anterior.
fn cadena(dato: &Signal<i64>, niveles: usize) -> Vec<Computed<i64>> {
    let dato = dato.clone();
    let mut cadena = vec![Computed::new(move || dato.get())];
    for _ in 1..niveles {
        let anterior = cadena[cadena.len() - 1].clone();
        cadena.push(Computed::new(move || anterior.get() + 1));
    }
    cadena
}

/// Cuenta las entregas de `s`.
fn contar(s: &Signal<i64>) -> (Arc<AtomicUsize>, Subscription) {
    let veces = Arc::new(AtomicUsize::new(0));
    let contador = Arc::clone(&veces);
    let suscripcion = s.subscribe(move |_| {
        contador.fetch_add(1, Ordering::SeqCst);
    });
    (veces, suscripcion)
}

#[test]
fn sin_nada_pendiente_se_cumple_en_el_acto() {
    let mut b = Banco::nuevo();
    let barrera = b.runtime.barrier();
    assert_eq!(b.asentar(&barrera), Settling::Settled);
}

#[test]
fn una_llamada_alcanza_para_cualquier_profundidad_admitida() {
    for niveles in [1, 2, 4, 8, 16, 32, 63, 64] {
        let mut b = Banco::nuevo();
        let dato = b.senal(0);
        let cadena = cadena(&dato, niveles);
        dato.set(1_000);
        let barrera = b.runtime.barrier();
        assert_eq!(b.asentar(&barrera), Settling::Settled, "{niveles} niveles");
        let ultimo = cadena[niveles - 1].get();
        assert_eq!(ultimo, 1_000 + niveles as i64 - 1, "{niveles} niveles");
    }
}

/// Más allá de `HOP_LIMIT` el final de la cadena conserva lo viejo, y otra barrera se
/// cumpliría sin notarlo.
#[test]
fn una_cadena_demasiado_larga_se_informa_y_se_recuerda() {
    let mut b = Banco::nuevo();
    let dato = b.senal(0);
    let cadena = cadena(&dato, HOP_LIMIT as usize + 6);
    let ultimo = cadena.last().unwrap().clone();
    let antes = ultimo.get();
    dato.set(1_000);
    let barrera = b.runtime.barrier();
    assert_eq!(b.asentar(&barrera), Settling::NotConverged);
    assert_eq!(ultimo.get(), antes);
    let otra = b.runtime.barrier();
    assert_eq!(b.asentar(&otra), Settling::Settled);
    assert_eq!(b.runtime.stale(), Some(Stale::Dropped));
    drop((cadena, ultimo));
    assert_eq!(b.runtime.stale(), None);
}

/// La señal cuyo aviso se descartó vuelve a entregarse: ya no hay nada viejo.
#[test]
fn un_aviso_descartado_se_olvida_cuando_la_senal_vuelve_a_entregarse() {
    let mut b = Banco::nuevo();
    let s = b.senal(0);
    let (veces, _suscripcion) = contar(&s);
    {
        let _hop = crate::state::notification::HopGuard::install(HOP_LIMIT + 1);
        s.set(1);
    }
    b.runtime.drain();
    assert_eq!(b.runtime.stale(), Some(Stale::Dropped));
    s.set(2);
    let barrera = b.runtime.barrier();
    assert_eq!(b.asentar(&barrera), Settling::Settled);
    assert_eq!(b.runtime.stale(), None);
    assert_eq!(veces.load(Ordering::SeqCst), 1);
}

#[test]
fn el_presupuesto_es_uno_solo_para_todos_los_niveles() {
    let mut b = Banco::nuevo();
    let dato = b.senal(0);
    let cadena = cadena(&dato, 9);
    b.limitar(Some(3));
    dato.set(1);
    let barrera = b.runtime.barrier();
    // 9 niveles de una evaluación, de a tres por llamada, y una más para el aviso del
    // último, que no tiene suscriptores.
    assert_eq!(b.asentar(&barrera), Settling::OutOfBudget);
    assert_eq!((cadena[2].get(), cadena[3].get()), (3, 3));
    assert_eq!(b.llamadas(&barrera), 3);
    assert_eq!(cadena[8].get(), 9);
}

/// Con el tiempo agotado cada llamada avanza al menos una entrega.
#[test]
fn sin_tiempo_igual_avanza() {
    let mut b = Banco::nuevo();
    let dato = b.senal(0);
    let cadena = cadena(&dato, 5);
    b.runtime.set_drain_budget(DrainBudget {
        max_invocations: None,
        max_duration: Some(Duration::ZERO),
    });
    dato.set(1);
    let barrera = b.runtime.barrier();
    assert!((2..=6).contains(&b.llamadas(&barrera)));
    assert_eq!(cadena[4].get(), 5);
}

/// Lo que no tiene suscriptores también gasta tiempo: no se recorre todo de una vez.
#[test]
fn sin_tiempo_tampoco_recorre_una_cola_sin_suscriptores() {
    let mut b = Banco::nuevo();
    let sueltas: Vec<_> = (0..1_000).map(|_| b.senal(0)).collect();
    b.runtime.set_drain_budget(DrainBudget {
        max_invocations: None,
        max_duration: Some(Duration::ZERO),
    });
    for s in &sueltas {
        s.set(1);
    }
    let barrera = b.runtime.barrier();
    // De a 256.
    assert_eq!(b.llamadas(&barrera), 4);
}

/// Una cola larga avanza en proporción al presupuesto. Si cada llamada sacara y
/// devolviera la cola entera gastaría el tiempo en eso, y entregaría de a una.
#[test]
fn una_cola_larga_avanza_en_cada_llamada() {
    const TOTAL: usize = 20_000;
    let mut b = Banco::nuevo();
    let senales: Vec<_> = (0..TOTAL).map(|_| b.senal(0)).collect();
    let cuentas: Vec<_> = senales.iter().map(contar).collect();
    b.runtime.set_drain_budget(DrainBudget::default());
    for s in &senales {
        s.set(1);
    }
    let barrera = b.runtime.barrier();
    let llamadas = b.llamadas(&barrera);
    assert!(
        llamadas >= TOTAL / 1_024,
        "respeta el presupuesto: {llamadas}"
    );
    assert!(llamadas < TOTAL / 10, "{llamadas} llamadas");
    let entregas = cuentas.iter().map(|(n, _)| n.load(Ordering::SeqCst));
    assert_eq!(entregas.sum::<usize>(), TOTAL);
}

#[test]
fn lo_escrito_despues_no_la_demora_ni_se_entrega() {
    let mut b = Banco::nuevo();
    let (antes, despues) = (b.senal(0), b.senal(0));
    let (n_antes, _s1) = contar(&antes);
    let (n_despues, _s2) = contar(&despues);
    antes.set(1);
    let barrera = b.runtime.barrier();
    despues.set(1);
    assert_eq!(b.asentar(&barrera), Settling::Settled);
    let entregas = || {
        (
            n_antes.load(Ordering::SeqCst),
            n_despues.load(Ordering::SeqCst),
        )
    };
    assert_eq!(entregas(), (1, 0));
    assert!(b.runtime.has_pending(), "lo demás sigue en la cola");
    b.runtime.drain();
    assert_eq!(entregas(), (1, 1));
}

/// Una escritura nueva fusionada con la pendiente no la saca de la barrera, y no
/// produce dos entregas.
#[test]
fn una_escritura_fusionada_sigue_contando() {
    let mut b = Banco::nuevo();
    let dato = b.senal(0);
    let doble = cadena(&dato, 2);
    let (veces, _s) = contar(&dato);
    dato.set(1);
    let barrera = b.runtime.barrier();
    dato.set(2);
    assert_eq!(b.asentar(&barrera), Settling::Settled);
    assert_eq!((doble[1].get(), veces.load(Ordering::SeqCst)), (3, 1));
}

/// Igual si la fusión ocurre al devolver a la cola lo que no entró en el presupuesto.
#[test]
fn lo_devuelto_a_la_cola_conserva_su_origen() {
    let mut b = Banco::nuevo();
    let (primera, segunda) = (b.senal(0), b.senal(0));
    let copia = {
        let segunda = segunda.clone();
        Computed::new(move || segunda.get())
    };
    // Al entregar la primera se escribe la segunda, que espera en el mismo lote.
    let otra = segunda.clone();
    let _s = primera.subscribe(move |_| {
        // Como una escritura externa: sin heredar la ola.
        let _ajena = OriginGuard::install(Origin::fresh());
        otra.set(9);
    });
    b.limitar(Some(1));
    primera.set(1);
    segunda.set(1);
    let barrera = b.runtime.barrier();
    assert_eq!(b.asentar(&barrera), Settling::OutOfBudget);
    assert_eq!(copia.get(), 0);
    b.llamadas(&barrera);
    assert_eq!(copia.get(), 9);
}

/// 1000 señales que se vuelven a escribir sin pausa no demoran la barrera.
#[test]
fn mil_senales_que_no_paran_no_la_demoran() {
    let mut b = Banco::nuevo();
    let ruido: Vec<_> = (0..1_000).map(|_| b.senal(0)).collect();
    let cuentas: Vec<_> = ruido.iter().map(contar).collect();
    let dato = b.senal(0);
    let cadena = cadena(&dato, 16);
    b.limitar(Some(4));
    let mut vuelta = 0;
    let mut publicar = || {
        vuelta += 1;
        for s in &ruido {
            s.set(vuelta);
        }
    };
    dato.set(1);
    let barrera = b.runtime.barrier();
    let mut llamadas = 0;
    loop {
        publicar();
        llamadas += 1;
        match b.asentar(&barrera) {
            Settling::Settled => break,
            Settling::OutOfBudget => {}
            otro => panic!("{otro:?}"),
        }
        assert!(llamadas < 10, "el ruido la demora");
    }
    assert_eq!((cadena[15].get(), llamadas), (16, 5));
    let entregado: usize = cuentas.iter().map(|(n, _)| n.load(Ordering::SeqCst)).sum();
    assert_eq!(entregado, 0, "el ruido queda para el drenaje normal");
    b.limitar(None);
    b.runtime.drain();
    assert_eq!(cuentas[999].0.load(Ordering::SeqCst), 1);
}

/// El cursor que dejó un drenaje cortado también cuenta.
#[test]
fn espera_a_los_suscriptores_que_faltan() {
    let mut b = Banco::nuevo();
    let dato = b.senal(0);
    let cuentas: Vec<_> = (0..10).map(|_| contar(&dato)).collect();
    b.limitar(Some(3));
    dato.set(1);
    b.runtime.drain();
    let barrera = b.runtime.barrier();
    assert_eq!(b.asentar(&barrera), Settling::OutOfBudget);
    b.llamadas(&barrera);
    for (n, _) in &cuentas {
        assert_eq!(n.load(Ordering::SeqCst), 1, "una entrega por suscriptor");
    }
}

/// Dos computed que se alimentan entre sí: termina, lo informa y lo demás sigue.
#[test]
fn un_ciclo_indirecto_se_corta() {
    let mut b = Banco::nuevo();
    let (x, y) = (b.senal(0), b.senal(0));
    let (x2, y2) = (x.clone(), y.clone());
    let ida = Effect::new(move || {
        let v = x2.get();
        y2.set(v + 1);
    });
    let (x3, y3) = (x.clone(), y.clone());
    let vuelta = Effect::new(move || {
        let v = y3.get();
        x3.set(v + 1);
    });
    let ajena = b.senal(0);
    let (n, _s) = contar(&ajena);
    x.set(100);
    ajena.set(1);
    let barrera = b.runtime.barrier();
    assert_eq!(b.asentar(&barrera), Settling::NotConverged);
    assert_eq!(n.load(Ordering::SeqCst), 1);
    drop((ida, vuelta));
}

/// Un ciclo que recibe una escritura externa por vuelta reinicia el contador de
/// saltos: sin `depth` no terminaría nunca.
#[test]
fn un_ciclo_alimentado_desde_fuera_tambien_se_corta() {
    let mut b = Banco::nuevo();
    let x = b.senal(0);
    let propia = x.clone();
    let eco = Effect::new(move || {
        let v = x.get();
        x.set(v + 1);
    });
    b.limitar(Some(1));
    propia.set(100);
    let barrera = b.runtime.barrier();
    let mut llamadas = 0;
    let fin = loop {
        propia.update(|v| *v += 1_000);
        llamadas += 1;
        match b.asentar(&barrera) {
            Settling::OutOfBudget => assert!(llamadas < 500, "no se corta"),
            otro => break otro,
        }
    };
    assert_eq!(fin, Settling::NotConverged);
    drop(eco);
}

/// Computed que se puede detener a mitad de una evaluación.
struct Lento {
    computed: Computed<i64>,
    arranco: mpsc::Receiver<()>,
    seguir: mpsc::Sender<()>,
}

fn lento(dato: &Signal<i64>) -> (Lento, Arc<AtomicBool>) {
    let frenar = Arc::new(AtomicBool::new(false));
    let ((avisar, arranco), (seguir, compuerta)) = (mpsc::channel(), mpsc::channel());
    let (dato, freno, compuerta) = (dato.clone(), Arc::clone(&frenar), Mutex::new(compuerta));
    let computed = Computed::new(move || {
        let v = dato.get();
        if freno.swap(false, Ordering::SeqCst) {
            let _ = avisar.send(());
            let _ = lock(&compuerta).recv_timeout(TOPE);
        }
        v
    });
    let lento = Lento {
        computed,
        arranco,
        seguir,
    };
    (lento, frenar)
}

/// Otro hilo ya leyó el dato viejo cuando se crea la barrera.
#[test]
fn espera_a_la_evaluacion_de_otro_hilo_y_despierta() {
    let mut b = Banco::nuevo();
    let dato = b.senal(1);
    let (lento, frenar) = lento(&dato);
    let abajo = {
        let c = lento.computed.clone();
        Computed::new(move || c.get() * 10)
    };
    frenar.store(true, Ordering::SeqCst);
    let c = lento.computed.clone();
    let hilo = std::thread::spawn(move || c.refresh());
    lento.arranco.recv_timeout(TOPE).unwrap();
    dato.set(2);
    let barrera = b.runtime.barrier();
    assert_eq!(b.asentar(&barrera), Settling::Evaluating);
    assert_eq!(b.asentar(&barrera), Settling::Evaluating, "no bloquea");
    let avisos = b.avisos();
    lento.seguir.send(()).unwrap();
    avisos.recv_timeout(TOPE).expect("despierta al terminar");
    hilo.join().unwrap();
    assert_eq!(b.asentar(&barrera), Settling::Settled);
    assert_eq!((lento.computed.get(), abajo.get()), (2, 20));
}

/// Si la evaluación no cambia nada, su resultado no despierta a nadie: lo hace la barrera.
#[test]
fn una_evaluacion_sin_cambios_tambien_despierta() {
    let mut b = Banco::nuevo();
    let dato = b.senal(1);
    let (lento, frenar) = lento(&dato);
    frenar.store(true, Ordering::SeqCst);
    let c = lento.computed.clone();
    let hilo = std::thread::spawn(move || c.refresh());
    lento.arranco.recv_timeout(TOPE).unwrap();
    let barrera = b.runtime.barrier();
    assert_eq!(b.asentar(&barrera), Settling::Evaluating);
    let avisos = b.avisos();
    lento.seguir.send(()).unwrap();
    avisos.recv_timeout(TOPE).expect("despierta a la app");
    assert_eq!(hilo.join().unwrap(), 1, "no cambió");
    assert_eq!(b.asentar(&barrera), Settling::Settled);
}

/// La evaluación empezó después de la barrera, pero un aviso de la barrera la
/// encontró en curso: el valor que publique puede ser el viejo.
#[test]
fn un_aviso_anotado_en_una_evaluacion_nueva_tambien_se_espera() {
    let mut b = Banco::nuevo();
    let dato = b.senal(1);
    let (lento, frenar) = lento(&dato);
    dato.set(2);
    let barrera = b.runtime.barrier();
    frenar.store(true, Ordering::SeqCst);
    let c = lento.computed.clone();
    let hilo = std::thread::spawn(move || c.refresh());
    lento.arranco.recv_timeout(TOPE).unwrap();
    assert_eq!(b.asentar(&barrera), Settling::Evaluating);
    lento.seguir.send(()).unwrap();
    hilo.join().unwrap();
    assert_eq!(b.asentar(&barrera), Settling::Settled);
    assert_eq!(lento.computed.get(), 2);
}

#[test]
fn una_evaluacion_posterior_sin_avisos_no_la_demora() {
    let mut b = Banco::nuevo();
    let dato = b.senal(1);
    let (lento, frenar) = lento(&dato);
    let barrera = b.runtime.barrier();
    frenar.store(true, Ordering::SeqCst);
    let c = lento.computed.clone();
    let hilo = std::thread::spawn(move || c.refresh());
    lento.arranco.recv_timeout(TOPE).unwrap();
    assert_eq!(b.asentar(&barrera), Settling::Settled);
    lento.seguir.send(()).unwrap();
    hilo.join().unwrap();
}

/// Un segundo hilo que pide evaluar lo mismo no borra la anotación del primero.
#[test]
fn dos_hilos_sobre_el_mismo_computed() {
    let mut b = Banco::nuevo();
    let dato = b.senal(1);
    let (lento, frenar) = lento(&dato);
    frenar.store(true, Ordering::SeqCst);
    let c = lento.computed.clone();
    let hilo = std::thread::spawn(move || c.refresh());
    lento.arranco.recv_timeout(TOPE).unwrap();
    let barrera = b.runtime.barrier();
    assert_eq!(lento.computed.refresh(), 1, "no espera al otro hilo");
    assert_eq!(b.asentar(&barrera), Settling::Evaluating);
    lento.seguir.send(()).unwrap();
    hilo.join().unwrap();
    assert_eq!(b.asentar(&barrera), Settling::Settled);
}

#[test]
fn un_computed_detenido_por_un_panico_se_recuerda_mientras_se_pueda_leer() {
    let mut b = Banco::nuevo();
    let dato = b.senal(1);
    let origen = dato.clone();
    let fragil = Computed::new(move || {
        let v = origen.get();
        assert!(v != 2, "pánico de prueba");
        v
    });
    let origen = dato.clone();
    let efecto = Effect::new(move || assert!(origen.get() != 3, "pánico de prueba"));
    dato.set(3);
    let barrera = b.runtime.barrier();
    assert_eq!(b.asentar(&barrera), Settling::Settled);
    assert_eq!(b.runtime.stale(), None, "un efecto no guarda nada");
    dato.set(2);
    let barrera = b.runtime.barrier();
    assert_eq!(b.asentar(&barrera), Settling::Settled);
    assert_eq!(fragil.get(), 3);
    assert_eq!(b.runtime.stale(), Some(Stale::Stopped));
    // La salida sigue viva aunque se suelte el computed.
    let salida = fragil.signal().clone();
    drop(fragil);
    assert_eq!(b.runtime.stale(), Some(Stale::Stopped));
    drop(salida);
    assert_eq!(b.runtime.stale(), None);
    drop(efecto);
}

/// Lo que escribe un efecto también se espera, y cada efecto corre una vez por cambio.
#[test]
fn sigue_a_traves_de_un_efecto_y_no_repite_ninguno() {
    let mut b = Banco::nuevo();
    let (dato, copia) = (b.senal(0), b.senal(0));
    let corridas = Arc::new(AtomicUsize::new(0));
    let efecto = {
        let (dato, copia, corridas) = (dato.clone(), copia.clone(), Arc::clone(&corridas));
        Effect::new(move || {
            corridas.fetch_add(1, Ordering::SeqCst);
            copia.set(dato.get());
        })
    };
    let abajo = cadena(&copia, 3);
    dato.set(5);
    let barrera = b.runtime.barrier();
    assert_eq!(b.asentar(&barrera), Settling::Settled);
    assert_eq!((abajo[2].get(), corridas.load(Ordering::SeqCst)), (7, 2));
    drop(efecto);
}

#[test]
fn dependencias_que_cambian_mientras_se_asienta() {
    let mut b = Banco::nuevo();
    let (cual, izq, der) = (b.senal(0), b.senal(10), b.senal(20));
    let elegido = {
        let (cual, izq, der) = (cual.clone(), izq.clone(), der.clone());
        Computed::new(move || {
            if cual.get() == 0 {
                izq.get()
            } else {
                der.get()
            }
        })
    };
    let abajo = cadena(elegido.signal(), 2);
    der.set(21);
    cual.set(1);
    izq.set(11);
    let barrera = b.runtime.barrier();
    assert_eq!(b.asentar(&barrera), Settling::Settled);
    assert_eq!((elegido.get(), abajo[1].get()), (21, 22));
    assert_eq!(elegido.dependency_count(), 2);
}

/// Un diamante de ramas desiguales pasa por un valor mixto, pero no al terminar.
#[test]
fn un_diamante_desparejo_termina_coherente() {
    let mut b = Banco::nuevo();
    let dato = b.senal(1);
    let larga = cadena(&dato, 5);
    let suma = {
        let (dato, larga) = (dato.clone(), larga[4].clone());
        Computed::new(move || dato.get() + larga.get())
    };
    dato.set(100);
    let barrera = b.runtime.barrier();
    assert_eq!(b.asentar(&barrera), Settling::Settled);
    assert_eq!(suma.get(), 204);
}

#[test]
fn aplica_los_bindings_al_arbol() {
    let mut b = Banco::nuevo();
    let dato = b.senal(1);
    let texto = {
        let cadena = cadena(&dato, 4);
        Computed::new(move || cadena[3].get().to_string())
    };
    let vacio = Paint::Text {
        content: String::new(),
        font_size: 14.0,
        color: [1.0; 4],
        family: None,
        weight: None,
    };
    let id = b.tree.create_widget(None, Style::default(), vacio);
    let _binding = bind_text(&mut b.tree, id, texto.signal());
    dato.set(7);
    let barrera = b.runtime.barrier();
    assert_eq!(b.asentar(&barrera), Settling::Settled);
    assert!(matches!(b.tree.paint(id), Paint::Text { content, .. } if content == "10"));
}

/// Por qué ocurría ASYNC-037 en la app real: con el hub ligado y algo todavía en la
/// cola, un nivel nuevo no despierta y la cadena avanza un nivel por frame.
#[test]
fn con_la_cola_ocupada_un_nivel_nuevo_no_despierta() {
    let mut b = Banco::nuevo();
    let ligadura = b.runtime.bind_current_thread().unwrap();
    let ruido: Vec<_> = (0..40).map(|_| b.senal(0)).collect();
    let _cuentas: Vec<_> = ruido.iter().map(contar).collect();
    let dato = b.senal(0);
    let cadena = cadena(&dato, 4);
    b.limitar(Some(8));
    ruido.iter().for_each(|s| {
        s.set(1);
    });
    dato.set(1);
    let avisos = b.avisos();
    let mut frames = 0;
    while cadena[3].get() != 4 {
        drain_ui(&b.runtime, &mut b.tree);
        frames += 1;
    }
    assert!(frames > 5, "{frames}");
    // El primer despertar llega cuando la cola se vacía, no antes.
    assert!(avisos.try_iter().count() <= 4);
    // Lo mismo con la barrera: la cadena no espera detrás del ruido.
    ruido.iter().for_each(|s| {
        s.set(2);
    });
    dato.set(2);
    let barrera = b.runtime.barrier();
    b.limitar(None);
    assert_eq!(b.asentar(&barrera), Settling::Settled);
    assert_eq!(cadena[3].get(), 5);
    drop(ligadura);
}

/// Dentro de una entrega no se puede drenar: retorna sin colgarse.
#[test]
fn desde_una_entrega_no_hace_nada() {
    let b = Banco::nuevo();
    let dato = b.senal(0);
    let visto = Arc::new(Mutex::new(None));
    let (hub, anotar) = (Arc::clone(&b.hub), Arc::clone(&visto));
    let _s = dato.subscribe(move |_| {
        let runtime = StateRuntime::with_hub(Arc::clone(&hub));
        let barrera = runtime.barrier();
        *lock(&anotar) = Some(settle_ui(&runtime, &mut WidgetTree::new(), &barrera));
    });
    dato.set(1);
    b.runtime.drain();
    assert_eq!(*lock(&visto), Some(Settling::OutOfBudget));
}

#[test]
fn dos_barreras_a_la_vez() {
    let mut b = Banco::nuevo();
    let (uno, dos) = (b.senal(0), b.senal(0));
    let (n_uno, _s1) = contar(&uno);
    let (n_dos, _s2) = contar(&dos);
    uno.set(1);
    let primera = b.runtime.barrier();
    dos.set(1);
    let segunda = b.runtime.barrier();
    assert_eq!(b.asentar(&primera), Settling::Settled);
    assert_eq!(n_dos.load(Ordering::SeqCst), 0);
    assert_eq!(b.asentar(&segunda), Settling::Settled);
    let entregas = (n_uno.load(Ordering::SeqCst), n_dos.load(Ordering::SeqCst));
    assert_eq!(entregas, (1, 1));
}

/// En reposo no queda nada anotado ni que despierte.
#[test]
fn en_reposo_no_queda_nada() {
    let mut b = Banco::nuevo();
    let dato = b.senal(0);
    let cadena = cadena(&dato, 3);
    dato.set(1);
    let barrera = b.runtime.barrier();
    b.llamadas(&barrera);
    drop(barrera);
    let avisos = b.avisos();
    cadena[0].refresh();
    assert!(lock(&b.hub.barriers.evaluations).is_empty());
    assert_eq!(b.hub.barriers.waiting_since(0).len(), 0);
    assert!(!b.runtime.has_pending());
    assert!(avisos.try_recv().is_err());
}
