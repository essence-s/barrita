# Barrita — Status bar (Slint + Rust + Wayland)

## Integración Wayland (`slint-layer-shell`)

Crate externo que maneja la conexión Wayland, layer surfaces y el event loop.
Se usa como dependencia git:

```toml
slint-layer-shell = { git = "https://github.com/essence-s/slint-layer-shell" }
```

### Dependencias clave

- `slint = "1.17"` con renderer-skia
- `slint-layer-shell` (git) — Wayland layer-shell, compositor, seat, event loop. Despacha `PointerExited` al salir el puntero (resetea `has-hover`).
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

`control-center`, `tray-popup`, `tray-backdrop`, `notification-popup` y `osd-popup` son layer surfaces propias: se muestran/ocultan con el `WinHandle` (`show_again()` / `hide()`), no con `visible`.

Reglas que ya costaron un bug (el widget de media no abría el panel):

- **Margen superior = alto de la barra.** `exclusive_zone(-1)` pega el surface al borde de la pantalla: con `margins(0,...)` arranca en `y=0`, tapa la barra y su `TouchArea` se come el input de los widgets aunque el panel esté cerrado. Con `margins(34,...)` (alto de barra) queda justo debajo y la barra sigue clickeable.
- **Reveal por estado, no por hover del panel.** Al abrir, el puntero está en la barra, así que `has-hover` del panel es `false` y el contenido queda fuera del surface (invisible para siempre). Se anima con `y: ControlCenterAdapter.is-open ? 0px : -root.height`.
- **`is-open` se escribe en la instancia del panel.** Los globals de Slint son **por-window**: setearlo desde `StatusBarWindow` no mueve nada. El controller recibe `slint::Weak<crate::ControlCenter>` (mismo patrón que `popup.as_weak()` para el tray) y lo usa para el estado que dibuja el .slint.
- **Mostrar y después marcar el estado.** `show_again()` y recién 16ms después `is-open = true`, si no la animación aparece ya terminada; al cerrar, `is-open = false`, animar (200ms) y ocultar a los 210ms.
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

En Rust: dwell de 120ms antes de abrir (no se abre al pasar de camino), gracia de 400ms al salir cancelada por `ControlCenterAdapter.panel-hover(true)` cuando el puntero entra al panel, y el click sigue funcionando como toggle. Los timers (`Timer` single-shot) viven en `thread_local` y los callbacks corren en el hilo de UI.

## Bluetooth (icono de barra + página del control center)

El tile de Bluetooth de Quick Settings abre `BluetoothPage`, que sustituye al
`Dashboard` dentro del mismo surface (no otra layer surface).

- **Un solo hilo lee BlueZ** (`src/app/bluetooth/`): una conexión, un
  `GetManagedObjects` → `Snapshot { state, devices }`, y se empuja a las **dos**
  ventanas. `BluetoothAdapter` es por-window: la página lee la instancia del
  panel; si solo se actualiza la de la barra, la página no ve `powered`.
- **Los callbacks los dispara el panel** (`open-picker`, `close-picker`) y por
  eso se registran en la instancia del `ControlCenter`, no en la barra.
- **Las acciones van por `mpsc` a un hilo de comandos**: `Connect` puede tardar
  segundos; hacerlo en el callback de la UI congela el panel.
- **Descubrimiento acotado**: `SetDiscoveryFilter(DuplicateData=false)` +
  `StartDiscovery` al abrir la página, `StopDiscovery` al volver al dashboard o
  cerrar el panel. Mientras descubre se relee como mucho 1/s (`SCAN_POLL`); en
  reposo 30s. Entre lecturas, suelo de 200ms (`MIN_READ_GAP`) aunque lleguen
  ráfagas de señales.
- **RSSI no se muestra**: cambia en cada beacon y reescribiría el modelo en
  bucle. Solo se usa como pista de presencia (sin anuncio y sin emparejar, el
  dispositivo no está disponible). El modelo se actualiza por diff de filas
  para no perder el scroll.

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
- D-Bus por eventos, no polling: `iter(-1)` bloqueante + filtrar señal (`should_refresh`) + diff de estado + un solo `invoke_from_event_loop` solo si cambió (`src/app/media/`, `src/app/battery/`).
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
│       ├── bluetooth/
│       ├── colorize/
│       ├── article/
│       ├── logo/
│       ├── tray/
│       ├── control_center/
│       └── workspaces/
└── assets/icons/
```
