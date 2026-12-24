# Rays Tuner

Ecualizador local para los Moondrop Rays en Windows. Escrito en Rust, sin navegador y sin conexión a internet.

**[Descargar la última versión](https://github.com/Luuizzz/rays-tuner/releases/latest)**: un solo `.exe`, sin instalador. El SHA-256 está en las notas de cada versión.

![Rays Tuner con la respuesta real de los Rays](docs/ecualizador.png)

## Cómo escribe en los auriculares

- **Probar sin guardar en Rays:** hace sonar el perfil al momento. Queda en la RAM de los Rays y se pierde al desconectarlos, al pulsar «Dejar de probar» o al salir de la app.
- **Guardar en los Rays:** lo escribe en su memoria flash. Solo ocurre al pulsar ese botón, y nunca sin un respaldo previo en disco.

Mientras suena algo sin guardar, `en_ram.json` recuerda qué tenían los Rays. Si la app se cierra a la fuerza, al volver a abrirla devuelve ese sonido, salvo que los hayas desconectado o cambiado desde la web.

Cada envío se relee para comprobarlo. Si algo no coincide, la prueba sigue sonando, pero no se puede guardar en la memoria y la app muestra la diferencia. No incluye ningún comando de firmware.

## Uso

Abre `rays-tuner.exe` con los Rays conectados por USB-C. Para probarlo sin ellos, pulsa «Probar simulación» o ejecuta `rays-tuner.exe --simulado`.

- Arrastra un punto para cambiar frecuencia y ganancia. La rueda del ratón ajusta la Q y el doble clic pone la ganancia a cero.
- Suelta un `.txt` de AutoEQ sobre la ventana para importarlo. Solo se admiten filtros peaking y hasta 8 bandas.
- La gráfica muestra la respuesta de los Rays con tu sonido, y en gris la de los Rays sin ecualizar. Con «Solo EQ» (`Ctrl+B`) ves únicamente lo que añade el ecualizador.
- La respuesta sin ecualizar es la medición que muestra la web de Moondrop: 64 puntos, con 0 dB en 500 Hz. Tomada de los datos de `windowsedd/moondrop-hub-desktop` y contrastada con la gráfica de la web. Tu unidad puede variar un poco.
- Elegir un perfil solo lo muestra. «Probar sin guardar en Rays» (`Ctrl+P`) lo hace sonar, y mientras lo pruebas oyes cada cambio al momento.
- Los cambios no tocan el perfil hasta que pulses «Guardar» (`Ctrl+S`). Un punto amarillo marca el perfil en la lista.
- `Ctrl+Z` deshace, también si eliminas un perfil.

### Traer un preset de la web

1. Aplica en la web oficial el preset que te guste.
2. Vuelve a Rays Tuner. Detecta el cambio y lo muestra en «Mis Rays».
3. Pulsa «Guardar como perfil». Si es un preset de Moondrop, como FPS 1, ya propone su nombre. El explorador se abre en la carpeta de perfiles.

Si lo que tienen los Rays ya está entre tus perfiles, la app te dice en cuál. Para cambiar el nombre de un perfil, haz clic en su título.

### Personalizar

![Estilo grafito](docs/grafito.png)

- `Ctrl+L` recoge la barra lateral y deja solo los iconos. Al pulsar «Perfiles» se recoge la lista.
- En «Ajustes» (`Ctrl+,`) eliges el estilo (degradado, negro o grafito) y cambias los colores y el degradado del fondo, el movimiento, el tamaño de la interfaz, el idioma (español o inglés) y la carpeta de perfiles. Nada de eso se envía a los auriculares.

### Perfiles automáticos

![Perfiles automáticos por juego y app de música](docs/automatico.png)

En «Automático» eliges una app abierta y el perfil que le toca. Suenan sin guardarse en la memoria de los Rays.

- **Juegos:** el perfil suena mientras el juego esté abierto, aunque cambies de ventana. Con dos juegos manda el último que usaste.
- **Música:** entra tras 30 segundos seguidos en primer plano y sin juegos abiertos. Puedes elegir la espera, de 0 a 600 segundos. Se queda hasta que cierres la app. Un juego tiene prioridad y, al cerrarlo, la música vuelve al momento.
- «Desactivar» dura hasta que cierres esa app. El interruptor general también está en el icono de la bandeja.
- Si pulsas «Probar sin guardar en Rays» con otro perfil, el automático espera hasta que dejes de probarlo o salgas de la app.

Para saber qué está abierto solo se consulta la lista pública de procesos y ventanas de Windows. No abre ni modifica los procesos de los juegos y no pide permisos de administrador.

### Bandeja

Cerrar la ventana la esconde junto al reloj. Para cerrar la app y volver a tu sonido guardado, clic derecho en el icono y «Salir». En «Ajustes» puedes hacer que la X cierre del todo.

«Iniciar con Windows», también en «Ajustes», abre la app escondida en la bandeja. Usa la entrada de inicio de tu usuario, sin permisos de administrador.

### Dónde se guarda todo

En `%APPDATA%\RaysTuner\data`. La app crea las carpetas si no existen.

| Carpeta | Contenido |
|---|---|
| `perfiles` | Un archivo `.json` por perfil. Puedes copiar, renombrar o borrar archivos: la app los relee al volver a ella |
| `eliminados` | Los perfiles que borraste, por si quieres recuperarlos |
| `ajustes.json` | Aspecto de la app, tamaño de la ventana, carpeta de perfiles y perfiles automáticos |
| `respaldos` | Lo que tenían tus Rays, con los bytes originales |

## Estructura

| Crate | Responsabilidad |
|---|---|
| `rays-core` | Filtros, formato Q2.30, límites del DSP y perfiles |
| `rays-hid` | Protocolo USB, vista previa y guardado, dispositivo simulado e hilo de comunicación |
| `rays-app` | Interfaz con `egui` |

Los textos están en español en el código y la traducción al inglés en `crates/rays-app/assets/en.json`. Una prueba avisa si falta alguno.

Un filtro que no cabe en el DSP se rechaza con un aviso. Nunca se recorta, porque eso cambiaría el sonido.

## Compilar

En Windows o Linux:

```
cargo test
cargo build --release
```

El `.exe` de cada versión lo compila [GitHub Actions](.github/workflows/compilar.yml) desde este código, con las versiones fijadas en `rust-toolchain.toml` y `Cargo.lock`. Para obtenerlo en Ubuntu 24.04, instala `mingw-w64` y ejecuta `./compilar.sh`. Sale idéntico byte a byte si usas las mismas rutas que GitHub: el código en `/home/runner/work/rays-tuner/rays-tuner` y Rust en `/home/runner`. En otras rutas cambia el orden de algunas tablas internas.

Desde la 1.1.2 puedes comprobar que un `.exe` salió de este repositorio:

```
gh attestation verify rays-tuner.exe --repo Luuizzz/rays-tuner
```

## Protocolo

VID `0x35D8`, PID `0x011B`, informe HID `0x4B`. El conocimiento del protocolo procede de la documentación de [MoonDropEQ](https://github.com/WinGua/MoonDropEQ) y [Hub Moon](https://github.com/miyukivigil/hub_moon). El código es propio.

## Licencia

El código es [MIT](LICENSE). Quedan fuera:

- La medición de `crates/rays-app/src/response.rs`. Son datos de Moondrop, no nuestros, y se usan solo como referencia en la gráfica.
- Las dependencias, la fuente Inter y los iconos Lucide. Sus licencias están en [LICENCIAS-DE-TERCEROS.txt](LICENCIAS-DE-TERCEROS.txt).

Proyecto no oficial, sin relación con Moondrop.
