# Seguridad de una app

Para «revisá si mi aplicación es segura»: recorré la lista leyendo el código y la
configuración. Informá qué revisaste, qué encontraste con archivo y línea, y qué no
pudiste comprobar. Una lista completa no garantiza que la app sea segura.

## Datos y credenciales

- [ ] No hay claves, tokens ni contraseñas en el código, en `assets/` ni en Git. Lo que
      va dentro de un APK se puede extraer.
- [ ] Las contraseñas usan `secure: true` y los códigos `sensitive: true`, y se vacían
      después de enviar. No alcanza a copias ni a `Computed`: no los derives.
- [ ] Nadie prometió que la contraseña se ve oculta: **no se oculta**.
- [ ] Nada sensible en `persist_fallible`, restauración, `ui::hot::keep`, parámetros de
      ruta, `println!` ni mensajes de error. Nada de eso va cifrado.
- [ ] El token de sesión vive en memoria. Guardarlo exige el almacén del sistema
      (Keychain, Keystore), que NUI no ofrece: requiere una dependencia o código nativo.

## Servidor

- [ ] Solo HTTPS, sin desactivar la verificación de certificados.
- [ ] El servidor comprueba permisos y valida todo. Ocultar un botón no protege nada.
- [ ] Hay tiempo límite, y los pagos y pedidos llevan clave de idempotencia y no se
      reintentan solos.
- [ ] Lo que llega se valida antes de usarlo: tamaños, números, rutas de archivo.

## Cuentas

- [ ] Al salir se usa `switch_session` y `limpiar` vacía **todos** los datos de la cuenta.
- [ ] Las tareas de la cuenta se cierran antes ([async.md](async.md#tareas-por-cuenta)).
- [ ] Los archivos se separan por cuenta, con un nombre que no la identifique.
- [ ] Hay una prueba que entra con una cuenta, sale, entra con otra y no ve lo anterior.

## Android

- [ ] Solo los permisos que se usan.
- [ ] Con datos privados en archivos, agregá `android:allowBackup="false"` en
      `<application`. El manifiesto de `nui new` no lo trae y Android los respalda.
- [ ] La clave de firma no está en el proyecto y tiene copia.

## Dependencias

- [ ] `Cargo.lock` está en Git.
- [ ] `cargo audit` no informa vulnerabilidades. Es una herramienta aparte: pedí permiso
      para instalarla.
