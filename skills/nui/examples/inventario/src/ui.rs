//! Inventario: lista con búsqueda, ficha para editar y guardado en disco.
//!
//! `Store` tiene los datos; la lista visible es un `Computed` de los datos y la
//! búsqueda. Nadie "refresca" la pantalla: cambia el dato y se actualiza la fila.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use engine::EngineConfig;
use engine::error::PersistError;
use engine::state::persistence::{ErrorHook, file_codec, persist_fallible};
use engine::state::{Computed, PersistHandle, Signal, Store};
use ui::app::App;
use ui::nav::Navigator;
use ui::{EditorRef, UiContext};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Producto {
    id: u32,
    nombre: String,
    cantidad: u32,
}

struct Inventario {
    nav: Navigator,
    productos: Store<Vec<Producto>>,
    busqueda: Signal<String>,
    visibles: Signal<Vec<Producto>>,
    sin_resultados: Signal<bool>,
    aviso: Signal<String>,
    /// Soltar un `Computed` detiene la señal que publica.
    _derivados: (Computed<Vec<Producto>>, Computed<bool>),
    _guardado: Option<PersistHandle>,
}

impl Inventario {
    fn abrir_en(nav: Navigator, carpeta: std::io::Result<PathBuf>) -> Self {
        let productos = Store::new(vec![
            Producto {
                id: 1,
                nombre: "Café molido".to_owned(),
                cantidad: 12,
            },
            Producto {
                id: 2,
                nombre: "Yerba".to_owned(),
                cantidad: 30,
            },
            Producto {
                id: 3,
                nombre: "Azúcar".to_owned(),
                cantidad: 8,
            },
        ]);
        let aviso = Signal::new(String::new());
        // Si ya hay un archivo, `productos` toma su contenido acá mismo.
        let guardado = match carpeta {
            Ok(carpeta) => Some(guardar_en(&carpeta, &productos, aviso.clone())),
            Err(_) => {
                aviso.set("Los cambios no se van a guardar.".to_owned());
                None
            }
        };

        let busqueda = Signal::new(String::new());
        let (datos, texto) = (productos.clone(), busqueda.clone());
        let visibles = Computed::new(move || {
            let buscado = texto.get().trim().to_lowercase();
            datos.with(|todos| {
                todos
                    .iter()
                    .filter(|p| p.nombre.to_lowercase().contains(&buscado))
                    .cloned()
                    .collect::<Vec<_>>()
            })
        });
        let lista = visibles.signal().clone();
        let sin_resultados = Computed::new(move || lista.with(Vec::is_empty));
        Self {
            nav,
            productos,
            busqueda,
            visibles: visibles.signal().clone(),
            sin_resultados: sin_resultados.signal().clone(),
            aviso,
            _derivados: (visibles, sin_resultados),
            _guardado: guardado,
        }
    }

    fn abrir(&self, id: u32) {
        self.nav.push_with("producto", id.to_string());
    }

    fn nuevo(&self) {
        self.nav.push_with("producto", "nuevo");
    }
}

/// Formato de la app: una línea `id<TAB>cantidad<TAB>nombre` por producto.
/// Primera línea del archivo. Si el formato cambia, se aumenta y se siguen leyendo
/// las versiones anteriores.
const FORMATO: &str = "inventario 1";

fn guardar_en(
    carpeta: &Path,
    productos: &Store<Vec<Producto>>,
    aviso: Signal<String>,
) -> PersistHandle {
    let codec = file_codec(
        carpeta.join("productos.tsv"),
        |productos: &Vec<Producto>| {
            let mut lineas = vec![FORMATO.to_owned()];
            for p in productos {
                lineas.push(format!("{}\t{}\t{}", p.id, p.cantidad, p.nombre));
            }
            Ok(lineas.join("\n").into_bytes())
        },
        |bytes: &[u8]| {
            let texto = std::str::from_utf8(bytes)
                .map_err(|error| PersistError::corrupt(error.to_string()))?;
            leer(texto)
        },
    );
    let al_fallar: ErrorHook = Arc::new(move |_error| {
        aviso.set("No se pudo guardar el inventario.".to_owned());
    });
    persist_fallible(productos, codec, Some(al_fallar))
}

fn leer(texto: &str) -> Result<Vec<Producto>, PersistError> {
    let mut lineas = texto.lines();
    if lineas.next() != Some(FORMATO) {
        return Err(PersistError::corrupt("formato desconocido".to_owned()));
    }
    let productos: Vec<Producto> = lineas.map(leer_linea).collect::<Result<_, _>>()?;
    // Dos claves iguales en una lista cierran la app.
    let distintos: HashSet<u32> = productos.iter().map(|p| p.id).collect();
    if distintos.len() != productos.len() {
        return Err(PersistError::corrupt("producto repetido".to_owned()));
    }
    Ok(productos)
}

fn leer_linea(linea: &str) -> Result<Producto, PersistError> {
    let mut partes = linea.splitn(3, '\t');
    let mut siguiente = || {
        partes
            .next()
            .ok_or_else(|| PersistError::corrupt("línea incompleta".to_owned()))
    };
    let numero = |texto: &str| {
        texto
            .parse::<u32>()
            .map_err(|error| PersistError::corrupt(error.to_string()))
    };
    Ok(Producto {
        id: numero(siguiente()?)?,
        cantidad: numero(siguiente()?)?,
        nombre: siguiente()?.to_owned(),
    })
}

pub fn demo_config() -> EngineConfig {
    config_en(|| engine::storage_dir("ejemplo-inventario"))
}

/// La carpeta se resuelve dentro de `lazy`: en Android no existe antes.
fn config_en(carpeta: impl FnOnce() -> std::io::Result<PathBuf> + 'static) -> EngineConfig {
    ui::app::config(App::new("Inventario").background("#0F1420").lazy(|app| {
        let nav = Navigator::new();
        let inventario = Rc::new(Inventario::abrir_en(nav.clone(), carpeta()));
        let para_ficha = Rc::clone(&inventario);
        nav.route("lista", move |ui, _| lista(ui, &inventario))
            .route("producto", move |ui, id| ficha(ui, &para_ficha, &id))
            .start("lista");
        app.navigator(nav)
    }))
}

fn lista(ui: &mut UiContext<'_>, inventario: &Rc<Inventario>) {
    let _ = ui::view!(ui => Column {
        key: "lista",
        width: "100%",
        height: "100%",
        padding: 20,
        gap: 12,
        Text { key: "titulo", text: "Inventario", font_size: 28, color: "#F5F7FA" }
        TextField { key: "buscar", text: bind(inventario.busqueda), placeholder: "Buscar" }
        Scroll {
            key: "productos",
            width: "100%",
            grow: 1,
            gap: 8,
            // La clave es el producto entero: si cambia un dato, cambia la fila.
            // Con solo `producto.id`, en release la fila mostraría el dato viejo.
            for producto in inventario.visibles, key = producto.clone() {
                Row {
                    key: "fila",
                    width: "100%",
                    padding: 14,
                    radius: 12,
                    align: "center",
                    justify: "between",
                    background: "#1A2233",
                    on_click: action(inventario.abrir(producto.id)),
                    Text { key: "nombre", text: { producto.nombre.clone() }, color: "#F5F7FA" }
                    Text { key: "cantidad", text: { producto.cantidad.to_string() }, color: "#7FB2FF" }
                }
            }
            if inventario.sin_resultados {
                Text { key: "vacio", text: "No hay productos con ese nombre.", color: "#9AA4B8" }
            }
        }
        Text { key: "aviso", text: bind(inventario.aviso), color: "#FFB4A9" }
        Button {
            key: "nuevo",
            text: "Agregar producto",
            height: 48,
            background: "#3D7BFF",
            color: "#FFFFFF",
            on_click: action(inventario.nuevo)
        }
    });
}

// -------------------------------------------------------------------- ficha

/// Borrador de la ficha. El inventario no cambia hasta guardar.
struct Ficha {
    inventario: Rc<Inventario>,
    /// `None`: producto nuevo.
    id: Option<u32>,
    nombre: Signal<String>,
    cantidad: Signal<String>,
    aviso: Signal<String>,
    campo_nombre: EditorRef,
    campo_cantidad: EditorRef,
}

impl Ficha {
    fn guardar(&self) {
        // Un tabulador o un salto romperían el formato del archivo.
        let nombre = self.nombre.get().replace(['\t', '\n', '\r'], " ");
        let nombre = nombre.trim().to_owned();
        if nombre.is_empty() {
            self.aviso.set("Escribí un nombre.".to_owned());
            self.campo_nombre.focus();
            return;
        }
        let Ok(cantidad) = self.cantidad.get().trim().parse::<u32>() else {
            self.aviso
                .set("La cantidad es un número entero, desde 0.".to_owned());
            self.campo_cantidad.focus();
            return;
        };
        self.inventario.productos.dispatch(|productos| {
            let id = self
                .id
                .unwrap_or_else(|| productos.iter().map(|p| p.id).max().unwrap_or(0) + 1);
            let producto = Producto {
                id,
                nombre,
                cantidad,
            };
            match productos.iter_mut().find(|p| p.id == id) {
                Some(actual) => *actual = producto,
                None => productos.push(producto),
            }
        });
        self.inventario.nav.pop();
    }

    fn cancelar(&self) {
        self.inventario.nav.pop();
    }
}

fn ficha(ui: &mut UiContext<'_>, inventario: &Rc<Inventario>, parametro: &str) {
    let actual = parametro.parse::<u32>().ok().and_then(|id| {
        inventario
            .productos
            .with(|todos| todos.iter().find(|p| p.id == id).cloned())
    });
    let titulo = if actual.is_some() {
        "Editar producto"
    } else {
        "Producto nuevo"
    };
    let ficha = Rc::new(Ficha {
        inventario: Rc::clone(inventario),
        id: actual.as_ref().map(|p| p.id),
        nombre: Signal::new(
            actual
                .as_ref()
                .map(|p| p.nombre.clone())
                .unwrap_or_default(),
        ),
        cantidad: Signal::new(actual.map(|p| p.cantidad.to_string()).unwrap_or_default()),
        aviso: Signal::new(String::new()),
        campo_nombre: EditorRef::new(),
        campo_cantidad: EditorRef::new(),
    });
    let _ = ui::view!(ui => Scroll {
        key: "ficha",
        width: "100%",
        height: "100%",
        padding: 20,
        gap: 12,
        Text { key: "titulo", text: { titulo }, font_size: 28, color: "#F5F7FA" }
        TextField {
            key: "nombre",
            text: bind(ficha.nombre),
            placeholder: "Nombre",
            ime_action: "next",
            editor_ref: ref(ficha.campo_nombre)
        }
        TextField {
            key: "cantidad",
            text: bind(ficha.cantidad),
            placeholder: "Cantidad",
            on_submit: action(ficha.guardar),
            editor_ref: ref(ficha.campo_cantidad)
        }
        Text { key: "aviso", text: bind(ficha.aviso), color: "#FFB4A9" }
        Button {
            key: "guardar",
            text: "Guardar",
            height: 48,
            background: "#3D7BFF",
            color: "#FFFFFF",
            on_click: action(ficha.guardar)
        }
        Button { key: "cancelar", text: "Cancelar", height: 48, on_click: action(ficha.cancelar) }
    });
}

#[cfg(test)]
#[path = "banco.rs"]
mod banco;

#[cfg(test)]
mod pruebas {
    use std::path::PathBuf;
    use std::time::Duration;

    use super::{FORMATO, banco::Banco, config_en, leer};

    /// Carpeta propia por prueba: nunca la de la app instalada.
    fn carpeta(nombre: &str) -> PathBuf {
        let ruta = std::env::temp_dir().join(format!("nui-{nombre}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ruta);
        std::fs::create_dir_all(&ruta).expect("carpeta temporal");
        ruta
    }

    fn abrir(ruta: &PathBuf) -> Banco {
        let ruta = ruta.clone();
        Banco::abrir(move || config_en(move || Ok(ruta)))
    }

    /// Espera el guardado antes de borrar la carpeta: el vaciado es de todo el
    /// proceso, y uno fallido acá haría fallar a otra prueba.
    fn cerrar(app: Banco, ruta: PathBuf) {
        guardar_ya();
        drop(app);
        let _ = std::fs::remove_dir_all(ruta);
    }

    fn guardar_ya() {
        let informe = engine::state::persistence::flush_with_timeout(Duration::from_secs(2));
        assert!(informe.is_completed(), "{informe:?}");
    }

    #[test]
    fn busca_sin_distinguir_mayusculas() {
        let ruta = carpeta("busca");
        let mut app = abrir(&ruta);
        app.escribir("Buscar", "YER");
        assert!(app.hay("Yerba") && !app.hay("Azúcar"));
        app.escribir("YER", "zzz");
        assert!(app.hay("No hay productos con ese nombre."));
        cerrar(app, ruta);
    }

    #[test]
    fn edita_y_la_lista_cambia() {
        let ruta = carpeta("edita");
        let mut app = abrir(&ruta);
        app.tocar("Yerba");
        assert!(app.hay("Editar producto") && !app.hay("Inventario"));
        app.reemplazar("30", "12");
        app.tocar("Guardar");
        assert!(app.hay("Inventario") && app.hay("12") && !app.hay("30"));
        cerrar(app, ruta);
    }

    #[test]
    fn rechaza_una_cantidad_invalida() {
        let ruta = carpeta("invalida");
        let mut app = abrir(&ruta);
        app.tocar("Agregar producto");
        app.escribir("Nombre", "Té");
        app.escribir("Cantidad", "-4");
        app.tocar("Guardar");
        assert!(app.hay("La cantidad es un número entero, desde 0."));
        app.tocar("Cancelar");
        assert!(!app.hay("Té"));
        cerrar(app, ruta);
    }

    #[test]
    fn rechaza_un_archivo_que_no_entiende() {
        assert_eq!(
            leer(&format!("{FORMATO}\n1\t30\tYerba"))
                .map(|p| p.len())
                .ok(),
            Some(1)
        );
        assert!(leer("otro formato\n1\t30\tYerba").is_err());
        assert!(leer(&format!("{FORMATO}\n1\tmuchos\tYerba")).is_err());
        assert!(leer(&format!("{FORMATO}\n1\t30\tYerba\n1\t2\tTé")).is_err());
    }

    #[test]
    fn lo_guardado_vuelve_al_reabrir() {
        let ruta = carpeta("guardado");
        let mut app = abrir(&ruta);
        app.tocar("Agregar producto");
        app.escribir("Nombre", "Té en hebras");
        app.escribir("Cantidad", "4");
        app.tocar("Guardar");
        assert!(app.hay("Té en hebras"));
        guardar_ya();
        drop(app);
        let app = abrir(&ruta);
        assert!(app.hay("Té en hebras") && app.hay("4"));
        cerrar(app, ruta);
    }
}
