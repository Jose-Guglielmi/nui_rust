//! Ediciones al azar sobre una vista viva, comparadas con un modelo.
//!
//! El modelo predice la pantalla entera (textos, editores, contadores), el foco,
//! los `on_change` y los widgets montados. `QA_GEN_CAMBIOS` y `QA_GEN_SEMILLA`
//! amplían la corrida.

use crate::banco::*;
use engine::tree::WidgetId;
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use ui::hot::HotError;

struct Azar(u64);

impl Azar {
    fn hasta(&mut self, tope: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % tope.max(1) as u64) as usize
    }
}

#[derive(Clone, Debug)]
enum Nodo {
    Texto(String, String),
    Campo(String),
    Caja(String, &'static str, usize, Vec<Nodo>),
    Contador(String, String),
    Ficha(String, String),
    /// Bloques: solo cambian de sitio dentro de la raíz.
    Si(bool),
    Lista(char, bool),
}

impl Nodo {
    fn dsl(&self, out: &mut String) {
        match self {
            Self::Texto(key, texto) => {
                out.push_str(&format!(r#"Text {{ key: "{key}", text: "{texto}" }} "#));
            }
            Self::Campo(key) => out.push_str(&format!(
                r#"TextField {{ key: "{key}", placeholder: "{key}", text: "", on_change: action(m.cambio) }} "#
            )),
            Self::Caja(key, tipo, padding, hijos) => {
                out.push_str(&format!(r#"{tipo} {{ key: "{key}", padding: {padding}, "#));
                hijos.iter().for_each(|hijo| hijo.dsl(out));
                out.push_str("} ");
            }
            Self::Contador(key, tono) => {
                out.push_str(&format!(r#"Contador {{ key: "{key}", tono: "{tono}" }} "#));
            }
            Self::Ficha(key, tono) => {
                out.push_str(&format!(r#"Ficha {{ key: "{key}", tono: "{tono}" }} "#));
            }
            Self::Si(extra) => {
                let extra = if *extra { r#"Text { key: "extra", text: "extra" }"# } else { "" };
                out.push_str(&format!(
                    r#"if m.ver {{ Column {{ key: "si", {extra} TextField {{ key: "esi", placeholder: "esi", text: "" }} }} }} "#
                ));
            }
            Self::Lista(cual, extra) => {
                let extra = if *extra { r#"Text { key: "extra", text: "extra" }"# } else { "" };
                out.push_str(&format!(
                    r#"for f in m.{cual}, key = f.id {{ Row {{ key: "r{cual}", {extra} Text {{ key: "t", text: {{ f.nombre.clone() }} }} TextField {{ key: "el", placeholder: "el", text: "" }} }} }} "#
                ));
            }
        }
    }

    fn key(&self) -> &str {
        match self {
            Self::Texto(key, _)
            | Self::Campo(key)
            | Self::Caja(key, ..)
            | Self::Contador(key, _)
            | Self::Ficha(key, _) => key,
            Self::Si(_) => "#si",
            Self::Lista('a', _) => "#a",
            Self::Lista(..) => "#b",
        }
    }

    fn visitar<'a>(&'a self, visita: &mut dyn FnMut(&'a Nodo)) {
        visita(self);
        if let Self::Caja(_, _, _, hijos) = self {
            hijos.iter().for_each(|hijo| hijo.visitar(visita));
        }
    }
}

/// Lo que el usuario tiene a medias, por identidad.
#[derive(Clone, Default)]
struct Estado {
    campos: HashMap<String, String>,
    contadores: HashMap<String, i32>,
    filas: HashMap<(char, u32), String>,
    si: String,
    ver: bool,
    a: Vec<u32>,
    b: Vec<u32>,
    texto: String,
}

impl Estado {
    fn filas_de(&self, cual: char) -> &[u32] {
        if cual == 'a' { &self.a } else { &self.b }
    }

    fn pantalla(&self, nodo: &Nodo, out: &mut Vec<String>) {
        let valor = |key: &str| format!("[{}]", self.campos.get(key).map_or("", String::as_str));
        match nodo {
            Nodo::Texto(_, texto) => out.push(texto.clone()),
            Nodo::Campo(key) => out.push(valor(key)),
            Nodo::Caja(_, _, _, hijos) => hijos.iter().for_each(|hijo| self.pantalla(hijo, out)),
            Nodo::Contador(key, tono) => {
                out.push(tono.clone());
                out.push(self.contadores.get(key).copied().unwrap_or(0).to_string());
            }
            Nodo::Ficha(key, tono) => {
                out.push(tono.clone());
                out.push(valor(key));
                out.push(format!("[{}]", self.texto));
                out.push("[]".into());
            }
            Nodo::Si(extra) if self.ver => {
                if *extra {
                    out.push("extra".into());
                }
                out.push(format!("[{}]", self.si));
            }
            Nodo::Si(_) => {}
            Nodo::Lista(cual, extra) => {
                for fila in self.filas_de(*cual) {
                    if *extra {
                        out.push("extra".into());
                    }
                    out.push(format!("{cual}{fila}"));
                    let texto = self.filas.get(&(*cual, *fila));
                    out.push(format!("[{}]", texto.map_or("", String::as_str)));
                }
            }
        }
    }
}

struct Prueba {
    banco: Banco,
    raiz: Nodo,
    estado: Estado,
    azar: Azar,
    siguiente: usize,
    /// Avisos de `on_change` previstos.
    escritos: usize,
    rechazos: HashMap<String, usize>,
    /// Editor con el foco: su key o la de la ficha que lo contiene.
    foco: Option<String>,
}

fn inicial() -> Nodo {
    Nodo::Caja(
        "p".into(),
        "Column",
        0,
        vec![
            Nodo::Texto("t0".into(), "x0".into()),
            Nodo::Si(false),
            Nodo::Campo("e0".into()),
            Nodo::Lista('a', false),
            Nodo::Contador("c0".into(), "k0".into()),
            Nodo::Lista('b', false),
            Nodo::Ficha("f0".into(), "z0".into()),
        ],
    )
}

fn montar() -> Banco {
    Banco::new(|ui, m| {
        let _ = ui::view!(ui => Column { key: "p", padding: 0,
            Text { key: "t0", text: "x0" }
            if m.ver { Column { key: "si", TextField { key: "esi", placeholder: "esi", text: "" } } }
            TextField { key: "e0", placeholder: "e0", text: "", on_change: action(m.cambio) }
            for f in m.a, key = f.id { Row { key: "ra", Text { key: "t", text: { f.nombre.clone() } } TextField { key: "el", placeholder: "el", text: "" } } }
            Contador { key: "c0", tono: "k0" }
            for f in m.b, key = f.id { Row { key: "rb", Text { key: "t", text: { f.nombre.clone() } } TextField { key: "el", placeholder: "el", text: "" } } }
            Ficha { key: "f0", tono: "z0" }
        });
    })
}

fn cajas(nodo: &mut Nodo, out: &mut Vec<*mut Vec<Nodo>>) {
    if let Nodo::Caja(_, _, _, hijos) = nodo {
        out.push(hijos);
        hijos.iter_mut().for_each(|hijo| cajas(hijo, out));
    }
}

impl Prueba {
    fn new(semilla: u64) -> Self {
        let raiz = inicial();
        let mut dsl = String::new();
        raiz.dsl(&mut dsl);
        // Una vista ya editada en este proceso se monta con su última versión.
        let mut banco = montar();
        // La última registrada puede ser la de un componente interior; el
        // primer montaje, compilado, termina siempre en la vista de fuera.
        banco.vista = VISTAS.with(|vistas| {
            let mut vistas = vistas.borrow_mut();
            if vistas.is_empty() {
                vistas.push(banco.vista.clone());
            }
            vistas[0].clone()
        });
        banco.intentar(&dsl).unwrap();
        Self {
            banco,
            raiz,
            estado: Estado {
                ver: true,
                a: vec![1, 2],
                b: vec![1, 2],
                ..Estado::default()
            },
            azar: Azar(semilla.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1),
            siguiente: 1,
            escritos: 0,
            rechazos: HashMap::new(),
            foco: None,
        }
    }

    fn nuevo(&mut self) -> Nodo {
        let n = self.siguiente;
        self.siguiente += 1;
        match self.azar.hasta(6) {
            0 | 1 => Nodo::Texto(format!("t{n}"), format!("x{n}")),
            2 => Nodo::Campo(format!("e{n}")),
            3 => Nodo::Contador(format!("c{n}"), format!("k{n}")),
            4 => Nodo::Ficha(format!("f{n}"), format!("z{n}")),
            _ => Nodo::Caja(format!("b{n}"), "Column", self.azar.hasta(4), Vec::new()),
        }
    }

    /// Un contenedor cualquiera. La raíz sale más: allí están los bloques.
    fn con_caja<R>(&mut self, hacer: impl FnOnce(&mut Vec<Nodo>, &mut Azar, bool) -> R) -> R {
        let mut todas = Vec::new();
        cajas(&mut self.raiz, &mut todas);
        let cual = if self.azar.hasta(2) == 0 {
            0
        } else {
            self.azar.hasta(todas.len())
        };
        // SAFETY: un único puntero de la lista se usa a la vez y `self.raiz` no
        // se toca mientras tanto.
        let hijos = unsafe { &mut *todas[cual] };
        hacer(hijos, &mut self.azar, cual == 0)
    }

    fn es_bloque(nodo: &Nodo) -> bool {
        matches!(nodo, Nodo::Si(_) | Nodo::Lista(..))
    }

    fn editar(&mut self) {
        match self.azar.hasta(10) {
            0 | 1 => {
                let nodo = self.nuevo();
                self.con_caja(|hijos, azar, _| {
                    let en = azar.hasta(hijos.len() + 1);
                    hijos.insert(en, nodo);
                });
            }
            2 => self.con_caja(|hijos, azar, _| {
                let en = azar.hasta(hijos.len());
                if en < hijos.len() && !Self::es_bloque(&hijos[en]) {
                    hijos.remove(en);
                }
            }),
            // Mover dentro del mismo contenedor, bloques incluidos.
            3 | 4 => self.con_caja(|hijos, azar, _| {
                if hijos.len() > 1 {
                    let nodo = hijos.remove(azar.hasta(hijos.len()));
                    let en = azar.hasta(hijos.len() + 1);
                    hijos.insert(en, nodo);
                }
            }),
            // Mover a otro contenedor.
            5 => {
                let nodo = self.con_caja(|hijos, azar, _| {
                    let en = azar.hasta(hijos.len());
                    (en < hijos.len() && !Self::es_bloque(&hijos[en])).then(|| hijos.remove(en))
                });
                if let Some(nodo) = nodo {
                    self.con_caja(|hijos, azar, _| {
                        let en = azar.hasta(hijos.len() + 1);
                        hijos.insert(en, nodo);
                    });
                }
            }
            // Envolver.
            6 => {
                let n = self.siguiente;
                self.siguiente += 1;
                self.con_caja(|hijos, azar, _| {
                    let en = azar.hasta(hijos.len());
                    if en < hijos.len() && !Self::es_bloque(&hijos[en]) {
                        let nodo = hijos.remove(en);
                        hijos.insert(en, Nodo::Caja(format!("b{n}"), "Row", 1, vec![nodo]));
                    }
                });
            }
            // Deshacer un contenedor y dejar a sus hijos.
            7 => self.con_caja(|hijos, azar, _| {
                let en = azar.hasta(hijos.len());
                if let Some(Nodo::Caja(..)) = hijos.get(en)
                    && let Nodo::Caja(_, _, _, dentro) = hijos.remove(en)
                {
                    for (n, nodo) in dentro.into_iter().enumerate() {
                        hijos.insert(en + n, nodo);
                    }
                }
            }),
            // Propiedades, tipo y cuerpo de los bloques.
            _ => {
                let n = self.siguiente;
                self.siguiente += 1;
                self.con_caja(|hijos, azar, _| {
                    let en = azar.hasta(hijos.len());
                    match hijos.get_mut(en) {
                        Some(Nodo::Texto(_, texto)) => *texto = format!("x{n}"),
                        Some(Nodo::Caja(_, tipo, padding, _)) => {
                            *padding = azar.hasta(9);
                            *tipo = ["Column", "Row", "Scroll"][azar.hasta(3)];
                        }
                        Some(Nodo::Contador(_, tono) | Nodo::Ficha(_, tono)) => {
                            *tono = format!("w{n}");
                        }
                        Some(Nodo::Si(extra) | Nodo::Lista(_, extra)) => *extra = !*extra,
                        _ => {}
                    }
                });
            }
        }
    }

    fn keys(&self) -> Vec<String> {
        let mut keys = Vec::new();
        self.raiz
            .visitar(&mut |nodo| keys.push(nodo.key().to_owned()));
        keys
    }

    /// Texto que precede a cada editor y su handle, en orden de pantalla.
    fn editores(&self) -> Vec<(WidgetId, ui::hot::EditorHandle)> {
        let mut out = Vec::new();
        let mut pila = vec![self.banco.raiz];
        let tree = &self.banco.tree;
        while let Some(widget) = pila.pop() {
            if let Some(editor) = ui::hot::live_editor_for_test(tree.id(), widget) {
                out.push((widget, editor));
                continue;
            }
            pila.extend(tree.children(widget).iter().rev());
        }
        out
    }

    /// Editor que corresponde a la n-ésima `[…]` de la pantalla prevista.
    fn escribir_en(&mut self, indice: usize) {
        /// Dueño de cada editor de la pantalla, en orden.
        enum Duenio {
            Campo(String),
            Si,
            Fila(char, u32),
            Otro,
        }
        let mut duenios = Vec::new();
        self.raiz.visitar(&mut |nodo| match nodo {
            Nodo::Campo(key) => duenios.push(Duenio::Campo(key.clone())),
            Nodo::Ficha(key, _) => {
                duenios.push(Duenio::Campo(key.clone()));
                duenios.push(Duenio::Otro);
                duenios.push(Duenio::Otro);
            }
            Nodo::Si(_) if self.estado.ver => duenios.push(Duenio::Si),
            Nodo::Lista(cual, _) => duenios.extend(
                (self.estado.filas_de(*cual).iter()).map(|fila| Duenio::Fila(*cual, *fila)),
            ),
            _ => {}
        });
        let editores = self.editores();
        assert_eq!(editores.len(), duenios.len(), "editores montados");
        if duenios.is_empty() {
            return;
        }
        let indice = indice % duenios.len();
        let (widget, editor) = &editores[indice];
        let (widget, editor) = (*widget, editor.clone());
        let texto = format!("·{}", self.siguiente);
        self.siguiente += 1;
        let destino = match &duenios[indice] {
            Duenio::Campo(key) => {
                self.escritos += 1;
                self.foco = Some(key.clone());
                self.estado.campos.entry(key.clone()).or_default()
            }
            Duenio::Si => {
                self.foco = Some("#si".into());
                &mut self.estado.si
            }
            Duenio::Fila(cual, fila) => {
                self.foco = Some(format!("#{cual}{fila}"));
                self.estado.filas.entry((*cual, *fila)).or_default()
            }
            Duenio::Otro => return,
        };
        self.banco.tree.set_focus(Some(widget));
        escribir_al_final(&mut self.banco.tree, &editor, &texto);
        destino.push_str(&texto);
    }

    fn usar(&mut self) {
        match self.azar.hasta(8) {
            0..=2 => {
                let indice = self.azar.hasta(1000);
                self.escribir_en(indice);
            }
            3 => {
                let n = self.azar.hasta(4) as u32;
                let nuevas: Vec<u32> = (0..n)
                    .map(|i| (i * 3 + self.siguiente as u32) % 5)
                    .collect::<std::collections::BTreeSet<_>>()
                    .into_iter()
                    .collect();
                let cual = if self.azar.hasta(2) == 0 { 'a' } else { 'b' };
                self.estado
                    .filas
                    .retain(|(lista, fila), _| *lista != cual || nuevas.contains(fila));
                self.foco.take_if(|foco| {
                    foco.starts_with(&format!("#{cual}"))
                        && !nuevas.contains(&foco[2..].parse().unwrap())
                });
                let datos = items(&nuevas, &cual.to_string());
                if cual == 'a' {
                    self.estado.a = nuevas;
                    self.banco.m.a.set(datos);
                } else {
                    self.estado.b = nuevas;
                    self.banco.m.b.set(datos);
                }
            }
            4 => {
                self.estado.ver = !self.estado.ver;
                self.estado.si.clear();
                self.foco.take_if(|foco| foco == "#si");
                self.banco.m.ver.set(self.estado.ver);
            }
            5 => {
                self.estado.texto = format!("global{}", self.siguiente);
                self.siguiente += 1;
                self.banco.m.texto.set(self.estado.texto.clone());
                // Contrato previo: una escritura externa a la señal también avisa.
                self.raiz.visitar(&mut |nodo| {
                    if matches!(nodo, Nodo::Ficha(..)) {
                        self.escritos += 1;
                    }
                });
            }
            6 => {
                let mut contadores = Vec::new();
                self.raiz.visitar(&mut |nodo| {
                    if let Nodo::Contador(key, tono) = nodo {
                        contadores.push((key.clone(), tono.clone()));
                    }
                });
                if !contadores.is_empty() {
                    let (key, tono) = contadores.swap_remove(self.azar.hasta(contadores.len()));
                    let valor = self.siguiente as i32;
                    self.siguiente += 1;
                    POR_TONO.with(|senales| senales.borrow()[&tono].set(valor));
                    self.estado.contadores.insert(key, valor);
                }
            }
            _ => {
                self.banco.tree.set_focus(None);
                self.foco = None;
            }
        }
        self.banco.frame();
    }

    fn comprobar(&self, paso: &str) {
        let mut previsto = Vec::new();
        self.estado.pantalla(&self.raiz, &mut previsto);
        assert_eq!(self.banco.pantalla(), previsto, "{paso}");
        let tree = &self.banco.tree;
        let mut alcanzables = 0;
        let mut pila = vec![tree.root().unwrap()];
        while let Some(widget) = pila.pop() {
            alcanzables += 1;
            pila.extend(tree.children(widget));
        }
        assert_eq!(tree.len(), alcanzables, "widgets sueltos: {paso}");
        assert_eq!(
            ui::hot::live_editor_count_for_test(tree.id()),
            self.editores().len(),
            "editores registrados: {paso}"
        );
        assert_eq!(
            self.banco.m.cambios.load(Ordering::SeqCst),
            self.escritos,
            "on_change: {paso}"
        );
        // El foco sigue en el mismo campo mientras exista.
        let vivo = self.foco.as_ref().is_some_and(|foco| match foco.as_str() {
            "#si" => self.estado.ver,
            fila if fila.starts_with('#') => {
                let cual = fila.as_bytes()[1] as char;
                self.estado
                    .filas_de(cual)
                    .contains(&fila[2..].parse().unwrap())
            }
            key => self.keys().iter().any(|otra| otra == key),
        });
        assert_eq!(
            tree.focused().is_some(),
            vivo,
            "foco {:?}: {paso}",
            self.foco
        );
    }

    fn paso(&mut self, n: usize) {
        for _ in 0..self.azar.hasta(3) {
            self.usar();
        }
        self.comprobar(&format!("uso antes de {n}"));
        let anterior = (self.raiz.clone(), self.estado.clone());
        for _ in 0..=self.azar.hasta(3) {
            self.editar();
        }
        let mut dsl = String::new();
        self.raiz.dsl(&mut dsl);
        let contexto = format!("cambio {n}\n  antes: {:?}\n  dsl: {dsl}", anterior.0);
        match self.banco.intentar(&dsl) {
            Ok(()) => {
                let keys = self.keys();
                self.estado.campos.retain(|key, _| keys.contains(key));
                self.estado.contadores.retain(|key, _| keys.contains(key));
                if self
                    .foco
                    .as_ref()
                    .is_some_and(|foco| !foco.starts_with('#') && !keys.contains(foco))
                {
                    self.foco = None;
                }
            }
            Err(HotError::NeedsRebuild(motivo)) => {
                if std::env::var_os("QA_GEN_DETALLE").is_some() {
                    println!(
                        "RECHAZO {motivo}\n  {contexto}\n  estado: ver={} a={:?} b={:?}",
                        self.estado.ver, self.estado.a, self.estado.b
                    );
                }
                *self.rechazos.entry(motivo).or_default() += 1;
                (self.raiz, self.estado) = anterior;
            }
            Err(error) => panic!("{error}: {contexto}"),
        }
        self.comprobar(&contexto);
    }
}

#[test]
fn g01_ediciones_al_azar_coinciden_con_el_modelo() {
    let leer = |nombre: &str, defecto: u64| {
        std::env::var(nombre)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(defecto)
    };
    let (cambios, semilla) = (
        leer("QA_GEN_CAMBIOS", 1200) as usize,
        leer("QA_GEN_SEMILLA", 1),
    );
    // Un árbol nuevo cada 60 cambios: así no crece sin límite.
    let mut rechazos = HashMap::<String, usize>::new();
    let construcciones = CONSTRUCCIONES.with(Cell::get);
    for tanda in 0..cambios.div_ceil(60) {
        let actual = semilla * 100_000 + tanda as u64;
        let resultado = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut prueba = Prueba::new(actual);
            for n in 0..60 {
                prueba.paso(n);
            }
            prueba.rechazos
        }));
        match resultado {
            Ok(otros) => {
                for (motivo, veces) in otros {
                    *rechazos.entry(motivo).or_default() += veces;
                }
            }
            Err(_) => panic!("semilla {actual}"),
        }
    }
    println!(
        "{cambios} cambios, {} fichas construidas, rechazos: {rechazos:?}",
        CONSTRUCCIONES.with(Cell::get) - construcciones
    );
    assert!(
        rechazos.is_empty(),
        "ninguna de estas ediciones pide rebuild"
    );
}
