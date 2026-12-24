# Rays Tuner

Ecualizador local para los Moondrop Rays en Windows. Escrito en Rust, sin navegador y sin conexión a internet.

## Cómo escribe en los auriculares

- **Vista previa:** al elegir o editar un perfil suena al momento. Queda en la RAM de los Rays y se pierde al desconectarlos, al pulsar «Descartar» o al cerrar la app.
- **Guardar en los Rays:** lo escribe en su memoria flash. Solo ocurre al pulsar ese botón, y nunca sin un respaldo previo en disco.

Cada envío se relee para comprobarlo. Si algo no coincide, la vista previa sigue sonando, pero no se puede guardar en la memoria y la app muestra la diferencia. No incluye ningún comando de firmware.

## Uso

Abre `rays-tuner.exe` con los Rays conectados por USB-C. Para probarlo sin ellos, pulsa «Probar simulación» o ejecuta `rays-tuner.exe --simulado`.

- Arrastra un punto para cambiar frecuencia y ganancia. La rueda del ratón ajusta la Q y el doble clic pone la ganancia a cero.
- Suelta un `.txt` de AutoEQ sobre la ventana para importarlo. Solo se admiten filtros peaking y hasta 8 bandas.
- La gráfica muestra solo lo que añade el ecualizador: 0 dB son tus Rays sin ecualizar, no su respuesta medida.
- `Ctrl+Z` deshace, también si eliminas un perfil.

Los perfiles y respaldos están en `%APPDATA%\RaysTuner\data`.

## Estructura

| Crate | Responsabilidad |
|---|---|
| `rays-core` | Filtros, formato Q2.30, límites del DSP y perfiles |
| `rays-hid` | Protocolo USB, vista previa y guardado, dispositivo simulado e hilo de comunicación |
| `rays-app` | Interfaz con `egui` |

Un filtro que no cabe en el DSP se rechaza con un aviso. Nunca se recorta, porque eso cambiaría el sonido.

## Compilar

```
cargo test
cargo build --release
```

## Protocolo

VID `0x35D8`, PID `0x011B`, informe HID `0x4B`. El conocimiento del protocolo procede de la documentación de [MoonDropEQ](https://github.com/WinGua/MoonDropEQ) y [Hub Moon](https://github.com/miyukivigil/hub_moon). El código es propio.

Las fuentes Inter y Lucide conservan sus licencias en `crates/rays-app/assets/fonts`.

Proyecto no oficial, sin relación con Moondrop.
