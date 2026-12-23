# Organizar una app

Empezá con un archivo. Separá cuando duela, no antes.

## Lo que crea `nui new`

```text
mi-app/
├── Cargo.toml        engine y ui, por ruta
├── src/
│   ├── main.rs       entrada de escritorio
│   ├── lib.rs        entrada de Android
│   └── ui.rs         la app: demo_config() y las vistas
└── android/          proyecto de Gradle
```

`main.rs` y `lib.rs` llaman a `ui::demo_config`. No cambies el arranque ni renombres la
función. Los módulos nuevos sí se declaran en `lib.rs` (`pub mod modelo;`) y se usan
con `crate::modelo`.

## Arranque

```rust
pub fn demo_config() -> EngineConfig {
    ui::app::config(App::new("Pedidos").background("#0F1420").lazy(|app| {
        // Corre una vez, cuando el motor ya está listo.
        let carpeta = engine::storage_dir("pedidos").ok();
        let titulo = if carpeta.is_some() { "Pedidos" } else { "Sin almacenamiento" };
        app.root(move |ui| {
            let _ = ui::view!(ui => Text { key: "titulo", text: { titulo } });
        })
    }))
}
```

- `App::new(título)`: título de la ventana. `.background("#RRGGBB")`: fondo.
- `.root(|ui| …)`: una sola vista. `.navigator(nav)`: varias
  ([navigation.md](navigation.md)). Se usa uno de los dos.
- `.lazy(|app| …)`: obligatorio si al arrancar se leen datos. En Android la carpeta
  de datos no existe antes.
- `.safe_area(false)`: dibujar también debajo de las barras del sistema.
- `.restoration(…)`: recuperar la pantalla ([persistence.md](persistence.md)).
- El tamaño de la ventana no se puede elegir ([limitations.md](limitations.md)).

## Tres tamaños

### Sencilla: un archivo

Una o dos pantallas y un modelo. Todo en `src/ui.rs`, con sus pruebas al final. Es
el caso de `examples/contador` y `examples/login`.

### Mediana: por pantalla

Cuando `ui.rs` pasa de unas 500 líneas, o dos pantallas comparten controles:

```text
src/
├── ui.rs             demo_config() y rutas
├── modelo.rs         datos y reglas, sin interfaz
├── pantallas/        una función de montaje por archivo
└── componentes/      controles usados en dos o más pantallas
```

`modelo.rs` no usa `view!`: así se prueba sin ventana.

### Comercial: por responsabilidad

Cuando hay servidor, cuentas o varias personas trabajando:

```text
src/
├── ui.rs             demo_config(), rutas y permisos de cada ruta
├── tema.rs           colores y medidas, como constantes
├── dominio/          tipos y reglas del negocio
├── servicios/        API, almacenamiento: devuelven Result, no tocan señales
├── estado/           sesión y datos compartidos
├── pantallas/
└── componentes/
tests/                recorridos completos con el banco de pruebas
```

La dirección es una sola: pantallas → estado → servicios → dominio. Un servicio que
necesita mostrar algo devuelve un valor y la pantalla decide.

Para una app con cuentas, el modelo de cada cuenta se suelta entero al salir: ver
[cambio de cuenta](navigation.md#cambio-de-cuenta).
