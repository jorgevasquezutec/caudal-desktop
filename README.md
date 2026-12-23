# Caudal

Finanzas personales para Perú, en tu computadora. Caudal lee los avisos de tu banco, tus estados de cuenta y tus recibos, y
arma tus ingresos y gastos. Está escrito en Rust, interfaz incluida; de otros lenguajes solo usa dos bibliotecas: SQLite, en C, y
whisper.cpp, en C++, para escribir lo que dices.

- **Tus datos son tuyos.** Todo vive en una sola carpeta de tu computadora. No hay cuentas, servidor ni estadísticas de uso.
- **Con tu propio agente.** Lo que Caudal no sabe leer lo interpreta el agente que ya tienes instalado (Claude Code, Codex,
  Antigravity o Gemini CLI), con tu sesión y tu plan, o un modelo de Ollama que corre en tu computadora.
- **Tú decides.** Los agentes solo proponen. Nada cambia en tus cuentas hasta que lo confirmas, y se puede deshacer.

## Qué hace

- **Movimientos** en soles y dólares: a mano, desde el correo, desde estados de cuenta en PDF o desde una foto.
- **Categorías, etiquetas y reglas** que clasifican solas lo que llega.
- **Resumen** del mes, comparación con meses anteriores y tendencia del año.
- **Recurrentes, apartados y por cobrar**: lo que se repite, lo que separas de cada ingreso y lo que te deben.
- **Personas**: a quién le envías y de quién recibes.
- **Asistente**: pregúntale por tus cuentas o pídele cambios, escribiendo o hablando: registrar un pago, corregirlo, borrarlo.
- **Impuestos**: recibos por honorarios, pagos a cuenta de cuarta categoría, vencimientos y deducción adicional de 3 UIT.
- **Exportar** a CSV y PDF, y copias de seguridad automáticas.

Los montos de impuestos son estimaciones. Confírmalos en SUNAT antes de declarar o pagar.

## Instalar

Necesitas [Rust](https://rustup.rs) 1.89 o posterior, CMake y Clang (para la voz) y `pdftotext`, el programa que lee los PDF:

| Sistema | Antes de compilar |
|---|---|
| macOS | `xcode-select --install` y `brew install cmake poppler` |
| Debian o Ubuntu | `sudo apt install build-essential cmake libclang-dev poppler-utils libwebkit2gtk-4.1-dev libxdo-dev libdbus-1-dev libasound2-dev` |
| Windows | CMake, LLVM y Poppler en el `PATH`, y WebView2, que ya viene con Windows 11 |

En macOS, este comando deja la app en `target/Caudal.app`:

```sh
./scripts/empaquetar-mac.sh
```

En cualquier sistema también puedes abrirla directamente:

```sh
cargo run --release -p caudal-app
```

> Las pruebas de esta versión pasan en Ubuntu 22.04. La anterior, sin voz, también se probó en macOS y Debian 13. En Windows solo
> se probaron, con Wine, la lógica, los agentes y el servidor MCP: nadie ha visto todavía la ventana.

## Moverte por la app

La barra lateral lleva a cada sección y el menú tiene lo mismo con atajos. En Windows y Linux, usa Control en vez de ⌘.

| Atajo | Qué hace |
|---|---|
| ⌘N | Anota un movimiento, desde cualquier pantalla |
| ⌘1 a ⌘9 | Va a una sección |
| ⌘[ · ⌘] · ⌘T | Mes anterior, mes siguiente y este mes |
| ⌘F | Busca en Movimientos |
| ⌘E · ⇧⌘E | Exporta lo que ves a CSV o a PDF |
| ⌥⌘S | Muestra u oculta la barra lateral |

En Movimientos te mueves con las flechas, abres el detalle al costado con Intro y tienes más acciones con el botón derecho.
**Atajos**, arriba a la derecha de la lista, muestra las demás teclas. El modo oscuro sigue al de tu sistema.

## Tu agente

Instala uno y, si pide cuenta, inicia sesión en él desde tu terminal. Caudal lo encuentra solo; en **Ajustes** eliges cuál usar.

| Agente | Estado |
|---|---|
| [Claude Code](https://claude.com/claude-code) | Probado |
| [Codex](https://developers.openai.com/codex/cli) | Probado |
| [Antigravity CLI](https://antigravity.google/docs/install) | Probado. Es el que Google ofrece hoy para cuentas personales |
| [Gemini CLI](https://geminicli.com) | Google no permite usarlo con cuentas personales gratuitas o de suscripción; necesita una cuenta que sí lo admita |
| [Ollama](https://ollama.com) | Probado con `qwen3.5:9b-q4_K_M`. Aparecen los modelos que ya descargaste y saben usar herramientas |

Caudal abre el programa oficial tal como lo instalaste. Nunca lee ni guarda tus credenciales. Cuando lo abre, el agente queda
encerrado: sin terminal, sin archivos y sin web, solo con las herramientas de Caudal. **Lo que el agente lee viaja a la empresa
que lo opera** (Anthropic, OpenAI o Google), con las condiciones de tu cuenta con ella. Con Ollama no sale de tu computadora.
Si el que elegiste no está disponible, Caudal espera: nunca pasa tus documentos a otro sin que lo elijas.

Un modelo local pide varios GB de memoria libre, y uno chico se equivoca más: revisa con cuidado lo que propone. Si Ollama está
en otra máquina tuya, ábrele un túnel y Caudal lo encontrará como si fuera local; con `CAUDAL_OLLAMA` puedes indicar otra dirección:

```sh
ssh -N -L 11434:127.0.0.1:11434 mi-servidor
```

### Pedirle cambios

En **Asistente** puedes escribir o decir «gasté 25 soles en taxi», «eso fue ayer» o «borra el pago del gimnasio». El agente no
toca tus cuentas: deja una tarjeta con lo que cambiaría, y tú confirmas con un clic o respondiendo «sí». Después puedes deshacerlo.

### Hablarle

La primera vez, Caudal te ofrece descargar un modelo de voz de 190 MB; si ya tienes instalado el programa `whisper`, usa ese. Lo
que dices se convierte en texto en tu computadora: el audio no se envía ni se guarda. Con tu `whisper`, pasa por un archivo temporal
que se borra al terminar.

### Preguntarle desde tu terminal

Caudal también es un servidor MCP. **Ajustes** te da el comando exacto para agregarlo, parecido a este:

```sh
claude mcp add caudal -- /Applications/Caudal.app/Contents/MacOS/caudal mcp
```

Con `caudal mcp --solo-lectura`, el agente consulta tus cuentas pero no abre documentos ni deja propuestas.

## Conectar tu correo

Caudal habla directamente con Gmail u Outlook, así que cada persona usa su propia credencial. Es gratis y se hace una vez:
[guía paso a paso](docs/conectar-correo.md). Solo pide permiso de lectura.

Sin conectar el correo también puedes arrastrar archivos `.eml`, estados de cuenta y fotos a **Conexiones**.

## Venir de Caudal web

Con un respaldo de PostgreSQL, comprimido o en texto, y Caudal todavía sin movimientos:

```sh
caudal importar-web respaldo.dump --correo tu@correo.com
```

Trae movimientos, categorías, reglas, apartados, por cobrar e impuestos. No trae los permisos de correo, que se vuelven a
conectar, ni los adjuntos, que no están en el respaldo.

## Dónde están tus datos

| Sistema | Carpeta |
|---|---|
| macOS | `~/Library/Application Support/Caudal` |
| Linux | `~/.local/share/Caudal` |
| Windows | `%APPDATA%\Caudal` |

Con `CAUDAL_DATA_DIR` puedes elegir otra. La base es un archivo SQLite **sin cifrar**: protégela con el cifrado de tu disco
(FileVault, BitLocker o LUKS). Los permisos de correo y la clave de tus estados de cuenta no están ahí, sino en el llavero de tu
sistema. De los correos y archivos que descartas o que ya se registraron no se guarda el contenido, solo lo justo para no volver a
traerlos; la foto de una boleta queda como comprobante de su movimiento.

## Desarrollo

| Carpeta | Qué contiene |
|---|---|
| `crates/core` | Base de datos, cálculos y lectores de cada banco |
| `crates/net` | Correo, tipo de cambio y llavero |
| `crates/agents` | Cómo se abre y se encierra a cada agente |
| `crates/voice` | El micrófono y el paso de voz a texto |
| `crates/mcp` | Las herramientas que ven los agentes |
| `crates/app` | La ventana, con [Dioxus](https://dioxuslabs.com) |
| `crates/e2e` | Pruebas que manejan la app real |

```sh
cargo test --workspace --exclude caudal-e2e   # lógica
cargo test -p caudal-e2e                      # abre la app y la usa (macOS y Linux)
cargo test -p caudal-net llavero_real -- --ignored   # guarda y borra un dato en tu llavero
cargo clippy --workspace --all-targets
cargo run -p caudal-e2e --example galeria -- capturas   # una captura de cada pantalla, con datos inventados
CAUDAL_E2E_RELEASE=1 cargo run --release -p caudal-e2e --example muchos   # tiempos con 50 000 movimientos
```

Salvo la del llavero, las pruebas no usan el tuyo. Ninguna sale a internet y todas trabajan en carpetas temporales. En Linux sin
pantalla, corre las e2e con `dbus-run-session -- xvfb-run -a cargo test -p caudal-e2e`.

## Licencia

[GPL-3.0 o posterior](LICENSE). Caudal no está afiliado a ningún banco, a SUNAT, a Anthropic, a OpenAI ni a Google.
