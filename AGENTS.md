# Barrita — Status bar (Slint + Rust + Wayland)

## Integración Wayland (`slint-layer-shell`)

Crate externo que maneja la conexión Wayland, layer surfaces y el event loop.
Se usa como dependencia **path** mientras el repo no tenga publicado el soporte
de Slint 1.19 (sus internals de Skia van pinneados a la versión exacta):

```toml
slint-layer-shell = { path = "../slint-layer-shell" }
# slint-layer-shell = { git = "https://github.com/essence-s/slint-layer-shell" }
```

### Dependencias clave

- `slint = "1.19"` con renderer-skia (MSRV Rust 1.95)
- `slint-layer-shell` (path) — Wayland layer-shell, compositor, seat, event loop. Despacha `PointerExited` al salir el puntero (resetea `has-hover`).
- `mpris = "2.1"` — MPRIS media player D-Bus
- `dbus = "0.9"` — D-Bus (battery/UPower, media)
- `src/hypr.rs` — cliente IPC propio (`hyprctl -j` + `socket2`) para dock y
  workspaces. No se usa la crate `hyprland`: su última versión (0.4.0-beta.3)
  exige `id` en los workspaces y desde Hyprland 0.57 los named/special solo
  traen `address`/`type`/`name` (falla con `missing field 'id'`); además su
  listener termina el hilo si un evento no parsea.
- `system-tray = "0.8"` — StatusNotifierItem (system tray)
- `tokio = "1"` — Async runtime para tray client
- `chrono = "0.4"` — Fecha/hora para clock widget
- `image = "0.25"` — Decodificación de imágenes (tray icons, carátulas media con blur)
- `ureq = "3"` — Cliente HTTP blocking (carátulas MPRIS `https://`, solo hilo fondo)

## Paneles layer-shell (popups sobre la barra)

`control-center`, `control-center-backdrop`, `tray-popup`, `tray-backdrop`, `notification-popup` y `osd-popup` son layer surfaces propias: se muestran/ocultan con el `WinHandle` (`show_again()` / `hide()`), no con `visible`.

Reglas que ya costaron un bug (el widget de media no abría el panel):

- **Margen superior = alto de la barra.** `exclusive_zone(-1)` pega el surface al borde de la pantalla: con `margins(0,...)` arranca en `y=0`, tapa la barra y su `TouchArea` se come el input de los widgets aunque el panel esté cerrado. Con `margins(34,...)` (alto de barra) queda justo debajo y la barra sigue clickeable.
- **Reveal por estado, no por hover del panel.** Al abrir, el puntero está en la barra, así que `has-hover` del panel es `false` y el contenido queda fuera del surface (invisible para siempre). Se anima con `y: ControlCenterAdapter.is-open ? 0px : -root.height`.
- **`is-open` se escribe en la instancia del panel.** Los globals de Slint son **por-window**: setearlo desde `StatusBarWindow` no mueve nada. El controller recibe `slint::Weak<crate::ControlCenter>` (mismo patrón que `popup.as_weak()` para el tray) y lo usa para el estado que dibuja el .slint.
- **Mostrar y después marcar el estado.** `show_again()` y recién 16ms después `is-open = true`, si no la animación aparece ya terminada; al cerrar, `is-open = false`, animar (200ms) y ocultar a los 210ms.
- **Tamaño según la página, sin redimensionar la surface.** El dashboard mide 800×450 y `WifiPage`/`BluetoothPage` piden solo lo que mide su contenido: `needed-width` (barra de título) y `needed-height` (título + avisos + filas, tope 420px para que la lista scrollee). Ese tamaño viaja por el global de la página (`page-width`/`page-height`) porque **un id declarado dentro de un `if` no se puede leer desde el root** del panel. `ControlCenter` lo lee en `target-width`/`target-height` y anima la placa (`plate-width`/`plate-height`, 160ms) **dentro** de la surface: la surface se queda en 800×450 porque `WinHandle::set_size` desmapea el buffer, el puntero pierde el hover y el panel se cerraba solo al abrir una página. El sobrante transparente se recorta con la input region (`request-resize()` → `ControlCenterController::apply_input_region`, 180ms de debounce) para que no se coma los clicks. La placa va **centrada** en la surface (`plate-x`, `(800px - plate-width) / 2`); el panel sigue en `TOP | LEFT` con margen 283 = borde del dashboard en 1366.
- **La input region y el hueco del backdrop usan el mismo `plate-x` que el .slint.** Slint centra el root de una `Window` cuando es más chico que ella: con la placa sola en `width`/`height` quedaba a ~220px del borde mientras el recorte arrancaba en 0, así que media placa caía en el backdrop (cerraba la página) y la otra mitad en el aire del panel (no hacía nada). `apply_input_region` calcula `offset_x = (800 - ancho) / 2` con la misma fórmula; si cambia, cambiarla en los dos lados.
- **Con una página abierta el cierre es por click fuera, no por hover.** El dashboard se sigue cerrando al salir el puntero (es un panel de un vistazo), pero WiFi/Bluetooth no: ahí se elige red y se escribe la contraseña, así que el panel queda abierto hasta un click fuera. Lo captura `control-center-backdrop` (`src/app/control_center/backdrop.slint`, namespace `control-center-backdrop`): `TOP|LEFT|RIGHT`, `margins(0,0,0,0)`, alfa 1/255, `exclusive_zone(-1)` y capa `Overlay`, así cubre **toda** la pantalla, barra incluida (la barra va en `Top`), y solo se mapea mientras hay página abierta. Como también queda por encima del panel, `apply_input_region` le recorta la placa en la input region (tapa el hueco anterior con `add_input_region` antes de moverlo): los clicks sobre la placa llegan al panel y todo el resto —barra, franjas laterales, abajo— cae en el backdrop y llama a `close()`. Además el `TouchArea` raíz del panel tiene su propio `clicked`: llama a `dismiss()` (mismo `close()`) si el click cae fuera de `plate-x`..`plate-x + plate-width`, o en el triángulo transparente de las esquinas de abajo (radio 15). No es redundante: la input region se recorta recién 180ms después del cambio de tamaño y las esquinas redondeadas están dentro del rectángulo del hueco.
- **`tray-popup` se mueve con `WinHandle::set_margins`.** Surface de 200 de ancho (`TOP|RIGHT`, margen superior 34); la x la fija el margen derecho, alineado con el borde del icono pulsado (`right-clicked(int, length)` pasa `absolute-position.x`). `set_margins` es solo posición: no pide `configure` ni redraw, y se aplica **antes** de `show_again` para que no aparezca un frame en la posición anterior. No volver al surface a ancho completo + `popup-x`: asumía 1366 de ancho de pantalla.
- **El alto del menú es el del surface (`WinHandle::set_size`).** `TrayController::menu_height` calcula el alto con las mismas constantes que el `VerticalLayout` de `popup.slint` (`MENU_ROW`/`MENU_SEPARATOR`/`MENU_SPACING`/`MENU_PADDING`), se pasa al .slint como `menu-height` (ventana y placa) y se llama a `set_size(200, alto)`. `set_size` (en `slint-layer-shell`) redimensiona layer surface + buffer del renderer y espera el `configure`; **no** hay hueco transparente ni recorte manual de input region. **Si cambia el layout de popup.slint hay que cambiar esas constantes**, o quedan filas cortadas (`menu_height` acota a `POPUP_MAX_HEIGHT`, 480: menús más largos se recortan).
- **La placa lleva `y: 0` explícito.** Slint **centra** verticalmente el root de un `Window` cuando es más bajo que la ventana: antes, con surface fijo de 480 y placa de 132, el menú se dibujaba 174px por debajo del borde (se veía "muy abajo") y los clicks caían en el backdrop (cerraban en vez de elegir ítem). Ahora la ventana mide el contenido, pero el ancla explícita evita repetir el bug. Verificación: mover el puntero sobre una fila debe entrar a `tray-popup`, no a `tray-backdrop`.
- **Mostrar cuando ya hay items.** El menú se abre desde el hilo del cliente (`invoke_from_event_loop` del `ShowMenu`), con items, alto y margen ya fijados; antes se abría vacío y se recolocaba al llegar los items. Un item sin menú no abre nada.
- **Cada icono del tray tiene un solo `TouchArea` con `pointer-event`**, sin `clicked`: izquierdo = `item-clicked` (SNI `Activate`, abre la app) y derecho = `right-clicked` (menú). `clicked` no distingue botón, y el seat ya entrega `PointerEventButton.left/right` mapeados en `win_impl.rs`.
- **Cerrar el menú con un click fuera: surface aparte, no `grab_focus`.** `tray-popup` va en capa `Overlay` y `tray-backdrop` en `Top` (`src/app/tray/backdrop/backdrop.slint`), con `margins(34,0,0,0)` y `TOP|LEFT|RIGHT`: cubre todo menos la barra, así los iconos siguen clickeables y el menú queda siempre encima del backdrop. Es input puro (alfa 1/255, no 0, o Hyprland se salta la surface y no llega el click, igual que el hotspot del dock); su `clicked` oculta menú y backdrop. Layer-shell no tiene grab de puntero, así que esto no se puede resolver como un `xdg_popup`.
- **El estado abierto/cerrado lo lleva `TrayController`** (`Arc<AtomicBool>`, porque lo tocan el hilo de UI y el del cliente). Los tres caminos de cierre (ítem elegido, segundo click derecho, click fuera) bajan el flag y hacen `hide()` de los dos surfaces; `toggle` no se usa porque no dice qué hizo.
- Verificación rápida de geometría real: `hyprctl layers` muestra `xywh` de cada surface por namespace.

### Apertura por hover

El widget de media abre el control center solo con el puntero (`src/app/control_center/mod.rs`): un único `TouchArea` despacha `changed has-hover` a callbacks del global (sin solapes, como el dock).

```slint
TouchArea {
    changed has-hover => {
        if (self.has-hover) { MediaAdapter.hover-enter(); }
        else { MediaAdapter.hover-leave(); }
    }
}
```

En Rust: dwell de 120ms antes de abrir (no se abre al pasar de camino), gracia de 130ms al salir cancelada por `ControlCenterAdapter.panel-hover(true)` cuando el puntero entra al panel, y el click sigue funcionando como toggle. Esa gracia solo cierra el dashboard: con una página abierta (`picker != ""`) el hover no cierra nada. Los timers (`Timer` single-shot) viven en `thread_local` y los callbacks corren en el hilo de UI.

## Bluetooth (icono de barra + página del control center)

El tile de Bluetooth de Quick Settings abre `BluetoothPage`, que sustituye al
`Dashboard` dentro del mismo surface (no otra layer surface).

- **Un solo hilo lee BlueZ** (`src/services/bluetooth.rs` como lector,
  `src/app/bluetooth/` como controller): una conexión, un `GetManagedObjects`
  → `Snapshot { state, devices }`, que se publica en las **dos** ventanas con
  `Publisher::publish` (un solo aviso en vuelo, siempre el último snapshot).
  `BluetoothAdapter` es por-window: la página lee la instancia del panel; si
  solo se actualiza la de la barra, la página no ve `powered`.
- **Los callbacks los dispara el panel** (`open-picker`, `close-picker`) y por
  eso se registran en la instancia del `ControlCenter`, no en la barra.
- **Las acciones van por `mpsc` a un hilo de comandos**: `Connect` puede tardar
  segundos; hacerlo en el callback de la UI congela el panel.
- **Descubrimiento acotado**: `SetDiscoveryFilter(DuplicateData=false)` +
  `StartDiscovery` al abrir la página, `StopDiscovery` al volver al dashboard o
  cerrar el panel. Mientras descubre se relee como mucho 1/s (`SCAN_POLL`); en
  reposo 30s. Entre lecturas, suelo de 200ms (`MIN_READ_GAP`) aunque lleguen
  ráfagas de señales.
- **Guardar el emparejamiento exige `Pairable`.** Con `AlwaysPairable=false`
  (por defecto) el adaptador arranca con `Pairable=false`: `Pair` responde OK y
  `Paired=true`, pero el kernel devuelve `store_hint=0` y no guarda la clave
  (`Bonded=false`); al apagar el Bluetooth el dispositivo queda desemparejado
  y el siguiente intento da `AuthenticationRejected`. Antes de emparejar (y
  al encender el adaptador) se pone `Pairable=true`. Un emparejamiento solo
  cuenta como bueno si `Bonded=true` (fallback a `Paired` en BlueZ < 5.65);
  `services/bluetooth.rs` lee `Bonded` para la fila. `Trusted` no implica
  clave guardada.
- **RSSI no se muestra**: cambia en cada beacon y reescribiría el modelo en
  bucle. Solo se usa como pista de presencia (sin anuncio y sin emparejar, el
  dispositivo no está disponible). El modelo se actualiza por diff de filas
  para no perder el scroll.
- **Emparejamiento con agente propio.** El hilo de acciones registra un agente
  `org.bluez.Agent1` (`NoInputNoOutput`, `RequestDefaultAgent`) en su propia
  conexión: BlueZ usa el agente del mismo remitente D-Bus que llama a `Pair`.
  `Connect` empareja primero si `Paired` es falso (y marca `Trusted`), luego
  conecta. Las llamadas `Pair`/`Connect` usan `call_with_agent`, que bombea el
  canal para contestar los callbacks del agente; `send_with_reply_and_block`
  los descartaría y fallaría con "Authentication attempt without agent".
- **`Emparejado` = `Paired`, no `Trusted`.** `Trusted` solo marca confianza;
  un dispositivo con solo `Trusted` aparece como "Disponible" y al pulsarlo
  se empareja de verdad.

## Servicios (`src/services/`) — lectores agnósticos de Slint

`app/<widget>/` es la unidad de Slint; lo que lee el sistema vive en
`services/` y no sabe dibujar. Regla de dependencias:

- `app/<widget>/` **puede** importar `services::*`.
- `services/*` **no** toca `crate::app::*` ni `slint`: devuelve datos, y el
  controller del widget decide qué global escribe.

No vale envolver un service en otro: `services/wifi.rs` reusa constantes de
`services/network.rs` (mismas rutas de NetworkManager), nada más.

**`services/publisher.rs`** es el pegamento común para los hilos de estado:

```rust
let publisher = Publisher::new(move |info: NetworkInfo| { /* globals aquí */ });
publisher.publish(info);       // desde el hilo D-Bus
```

- Deja **un solo** `invoke_from_event_loop` en vuelo por fuente: mientras hay
  uno encolado, los avisos nuevos solo reemplazan el estado pendiente. Los
  hilos leen más rápido de lo que la UI dibuja (beacons, reescaneos) y encolar
  todos los estados llenaba el event loop de repaints que nadie ve.
- `apply` corre en el hilo de UI (ahí viven `Weak::upgrade` y los globals). El
  closure solo necesita `Send`; el `Mutex` interno lo hace `Sync`.
- Adoptado por network, battery, media, bluetooth y wifi. Los que necesitan
  diff de filas (bluetooth/wifi) lo hacen **dentro** del `apply`, contra el
  `VecModel` vivo, para no perder el scroll.

## WiFi (página del control center)

`WifiPage` se abre desde el tile de Quick Settings (`open-picker("wifi")`) y
sustituye al `Dashboard` en el mismo surface. Lector y acciones en
`src/services/wifi.rs`; hilo de estado, comandos y editor en `src/app/wifi/`.

- **La caché de APs de NM puede traer solo la red activa.** `nmcli` parece ver
  15 redes porque fuerza un escaneo; `AccessPoints` devolvía una. Al abrir la
  página se pide `RequestScan` (`WifiHandle::page_opened`), si no la lista sale
  casi vacía. El escaneo puede fallar con "immediately following previous
  scan": se ignora (es `debug`).
- **`Ssids` (plural) desde NM 1.14**, `Ssid` de fallback; se agrupa por SSID y
  gana el AP más fuerte (el activo manda). Los SSID ocultos (bytes vacíos) no
  se listan.
- **Conectar es asíncrono.** `AddAndActivateConnection`/`ActivateConnection`
  responden antes de asociar; la contraseña incorrecta aparece después como
  `ActiveConnection.State = 4`. Por eso el hilo de comandos espera el estado
  (hasta ~15s) y solo entonces reporta OK o error. Con perfil guardado se usa
  `ActivateConnection` (NM ya tiene la clave) y no se pide contraseña.
- **La intensidad se cuantiza a 5%** en el lector: los beacons la mueven cada
  pocos segundos y sin eso la lista se repinta sola (y el log se llena).
- **El editor de contraseña necesita foco de teclado.** Una layer surface
  arranca con `KeyboardInteractivity::None` y no recibe ni una tecla: el
  controller llama `WinHandle::grab_focus()` al abrirlo y `remove_focus()` al
  enviar/cancelar o al volver al dashboard (`Panel::reset_picker`). En Slint,
  `has-focus` es **de solo lectura**: se pide con
  `init => { self.focus(); }` en el `TextInput`.
- **Barra de estado y página miden cosas distintas.** El widget de red de la
  barra sigue `services::network` (internet real, `State == 70`); `WifiAdapter`
  es la radio (`WirelessEnabled`) y solo existe en el panel.

## Barra Material 3 (placa + cápsulas)

La barra es una placa translúcida que Hyprland difumina (`layerrule` sobre el
namespace `barrita`) con **cápsulas independientes** por grupo de widgets,
estilo Material 3 : pill completa y state layer al hover, **sin
borde** no dibujan hairline en las píldoras; la separación
la dan el relleno tonal y el aire). Tokens en `src/ui/styles/theme.slint`:

- `bar-surface` — placa; su alpha es lo que deja ver el blur del compositor.
- `bar-item-surface` / `bar-item-hover` — relleno y state layer de cada
  cápsula.
- `capsule-height` (26), `capsule-radius` (13), `capsule-gap` (6),
  `bar-padding` (8).
- Surface = `bar-height` (34) + `bar-taper` (15, curvas cóncavas de los
  extremos); zona exclusiva 41, que deja 7px de aire entre la barra y las
  ventanas. El input se recorta al cuerpo (`subtract_input_region` de todo el
  surface + `add_input_region` de los 34px), si no la franja de curvas se come
  los clicks sobre las ventanas.

El widget de media conserva su diseño interno (carátula, controles) y solo
adopta el relleno de cápsula; el resto de los widgets son cápsulas
simples, no una cápsula dentro de otra.

## Widget Architecture Pattern

Cada widget sigue este patrón (`src/app/<widget>/`):

### 1. UI (`<widget>.slint`) — Solo declarativa

Define un **`global`** propio para el estado y callbacks, y el componente visual que lo consume directamente:

```slint
export global ClockAdapter {
    in-out property <string> current-time;
    callback show-time;
}

export component ClockWidget inherits Rectangle {
    Text { text: ClockAdapter.current-time; }
    TouchArea {
        clicked => { ClockAdapter.show-time(); }
    }
}
```

Reglas:

- El `global` **se exporta** (para que Rust pueda accederlo)
- El componente **no tiene** `callback` propio — usa el global directo
- El componente **no recibe** `in property` de state — lee del global
- `TouchArea` hermanos solapados = hover exclusivo (gana el superior). Para enter/leave fiables: un solo `TouchArea` sin solapes (`src/app/dock/`).
- D-Bus por eventos, no polling: `iter(-1)`/`read_write` bloqueante + filtrar señal (`should_refresh`) + diff de estado + `Publisher::publish` (`src/services/publisher.rs`), que deja un solo `invoke_from_event_loop` en vuelo y siempre con el último estado.
- `slint::Image` no es `Send`: cruzar píxeles crudos (`Vec<u8>` + dims) al event-loop y construir la imagen dentro (`src/ui/image.rs:rgba_to_slint_image`, como el tray).

### 2. Controller (`mod.rs`) — Lógica Rust

```rust
use slint::ComponentHandle;

pub struct ClockController;

impl ClockController {
    pub fn connect(window: &crate::StatusBarWindow) {
        let adapter = window.global::<crate::ClockAdapter>();
        adapter.on_show_time(|| {
            log::info!("[clock] show time clicked");
        });
    }
}
```

### 3. Adapter central (`src/ui/adapters.rs`)

Orquesta todos los controllers con **un solo argumento**, el `Ios`:

```rust
use crate::shell::Ios;

pub fn connect_all(ios: &Ios) {
    ClockController::connect(ios.bar);
    MediaController::connect(ios.bar);
    TrayController::connect(
        ios.bar,
        ios.tray.handle.clone(),
        ios.tray.ui.clone(),
        ios.backdrop.handle.clone(),
        ios.backdrop.ui.clone(),
    );
    // ... resto de controllers
}
```

Reglas del pegamento (las que evitan el embudo de 15 parámetros):

- **Nada de `WinHandle` ni `Weak` sueltos en las firmas.** Cada surface es una
  `Surface<T> { ui, handle }` dentro de `Ios` (`src/shell.rs`); un controller
  pide la surface completa, no dos parámetros por ventana.
- **Añadir una surface = una entrada en `shell!` + un campo en `Ios`.** Si
  tocas `lib.rs`, algo se está colando.
- **La config se carga una vez** en `run()` y llega por `Ios.config`
  (`Arc<Config>`); ningún controller llama a `load_or_create_config()`.
- `shell.hidden`/`Shell::new()` ya aplica `hide()` a los popups; no lo repitas
  a mano en `lib.rs`.

### 4. Entry point (`src/ui/app.slint`)

Importa y re-exporta los globals para que Slint genere el Rust code:

```slint
import { ClockAdapter } from "../app/clock/clock.slint";
import { StatusBarWindow } from "status_bar.slint";
// ...

export { StatusBarWindow, ClockAdapter, ... }
```

### 5. Main (`src/main.rs`) — solo init

```rust
fn main() {
    env_logger::init();
    barrita::run();
}
```

### 6. Lib (`src/lib.rs`) — setup

```rust
slint::include_modules!();

mod app;
mod config;
mod hypr;
mod services;
mod shell;
mod ui;

use std::sync::Arc;

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let config = Arc::new(config::load_or_create_config());

    let shell = shell::Shell::new();   // confs + spawn + hide (macro `shell!`)
    shell.apply_input_regions();
    ui::adapters::connect_all(&shell::Ios::new(&shell, config));

    shell.run()
}
```

## Estructura del proyecto

```
barrita/
├── src/
│   ├── main.rs
│   ├── lib.rs              # solo init: config + Shell + connect_all + run
│   ├── shell.rs            # confs de surface, `shell!`, input regions, Ios
│   ├── config.rs
│   ├── hypr.rs              # IPC Hyprland propio (hyprctl -j + socket2)
│   ├── services/            # lectores del sistema, sin Slint
│   │   ├── publisher.rs     # un aviso a la UI por fuente, último estado
│   │   ├── network.rs       # NetworkManager: estado de la barra
│   │   ├── wifi.rs          # NetworkManager: página WiFi (APs, perfiles)
│   │   └── bluetooth.rs     # BlueZ: adaptador + dispositivos
│   ├── ui/
│   │   ├── app.slint
│   │   ├── bar.slint
│   │   ├── styles/theme.slint
│   │   ├── adapters.rs
│   │   └── image.rs
│   └── app/
│       ├── dock/            # Dock + hotspot (auto-hide por eventos, [dock] en config.toml)
│       ├── screenshot/
│       ├── clock/
│       ├── media/
│       ├── battery/
│       ├── network/
│       ├── wifi/            # página WiFi del control center
│       ├── bluetooth/       # icono + página de dispositivos (lector en services/)
│       ├── colorize/
│       ├── article/
│       ├── logo/
│       ├── tray/
│       ├── control_center/
│       └── workspaces/
└── assets/icons/
```
