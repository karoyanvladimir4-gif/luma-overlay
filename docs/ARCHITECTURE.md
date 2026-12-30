# Архитектура Luma Overlay

Документ описывает, как устроено приложение: потоки, окна, движок рисования, горячие клавиши, экспорт и оболочку настроек. Код — на Rust (edition 2021), ядро — `src-tauri/src`, интерфейс — `ui/`.

## 1. Принципы

1. **Вся логика продукта — в Rust.** Рисование, ввод, режимы мыши, горячие клавиши, окна, рендеринг, экспорт и хранение настроек реализованы в `luma-overlay` (lib). Оверлей не использует браузер и WebView2: он состоит из нативных слоистых окон Win32.
2. **Tauri 2 — только окно настроек.** WebView2 показывает `ui/` (статические HTML/CSS/JS, без сборщика и Node.js) и вызывает типизированные команды. В `ui/app.js` нет рисования и игровой логики: он отображает состояние, пришедшее из Rust, и отправляет команды.
3. **Один источник истины для настроек.** `AppSettings` (`config/settings.rs`) — сериализуемая модель со значениями по умолчанию для каждого поля. Каждое поле используется в рантайме; декоративных настроек нет. При загрузке и перед сохранением выполняется `sanitize()`.
4. **Чистые функции там, где возможно.** Раскладка панели инструментов и панели, модель комбинаций, автомат горячих клавиш, геометрия, история, план экспорта, режимы взаимодействия вынесены в функции без Win32-зависимостей и покрыты модульными тестами. Win32-обёртки изолированы в `platform/`, `overlay/window.rs` и `hotkeys/manager.rs`.
5. **Честная производительность.** Кадры растеризуются только при изменении пикселей (dirty-флаги), таймеры работают только когда есть анимация/ввод, в покое оверлей спит.

## 2. Потоки

| Поток | Роль |
|---|---|
| **Главный поток (Tauri/WebView2)** | Окно настроек, цикл событий Tauri, команды, трей. |
| **`luma-overlay` (оверлейный поток)** | Создаёт все окна оверлея и владеет `OverlayRuntime`: обрабатывает команды из канала, оконные сообщения и дедлайны в цикле `MsgWaitForMultipleObjectsEx`, рендерит через слоистый `SceneCache` и вызывает `UpdateLayeredWindowIndirect` с dirty-rect. Единственный поток, трогающий окна-поверхности и `Engine`. |
| **`luma-hotkeys`** | Поток с `WH_KEYBOARD_LL` хуком, скрытым окном-приёмником сообщений и адаптивным watchdog (20 мс при активном/зажатом вводе, 1 с в простое); внутри — `HotkeyState`. |
| **`luma-hotkey-dispatch`** | Блокирующе читает сигналы хука и вызывает `AppController::on_hotkey_signal` (минимальная задержка). |
| **`luma-events`** | Читает `OverlayEvent` из канала оверлея и обновляет состояние/настройки/испускает события фронтенду. |
| **`luma-settings-saver`** | Раз в 180 мс проверяет флаг `save_dirty` и сохраняет JSON (debounce). |
| **Task-потоки Tauri** | `export_preview`, `export_now`, быстрый экспорт, захват скриншота, `list_windows`, `pick_folder` выполняются в `spawn_blocking`. |

Связь UI ↔ Rust:

- **Команды Tauri** (`app/commands.rs`, 48 команд объявлены в `AppManifest` и `capabilities/default.json`): `bootstrap`, `get_state`, `get_diagnostics`, `update_settings`, `reset_all_settings`, `reset_hotkeys_to_defaults`, `validate_hotkey`, `hotkey_reports`, `set_hotkey_recording`, `set_active`, `toggle_active`, `overlay_action`, `set_mouse_mode`, `list_windows`, `pick_folder`, `export_preview`, `export_now`, `reveal_path`, `open_app_folder`, `begin_region_selection`, `cancel_region_selection`, `hide_main_window`, а также сессии, DSL, self-check, буфер обмена, цвета, шрифты и диагностика.
- **События Rust → UI**: `luma://state` (снимок `OverlayRuntimeState`), `luma://settings`, `luma://toast`, `luma://params` (изменения параметров инструмента с панели инструментов), `luma://screenshot-captured`.

## 3. Карта модулей

| Модуль | Назначение |
|---|---|
| `app/state.rs` | `AppController`: настройки, runtime-снимок, хоткеи, обработка событий оверлея, экспорт, диагностика. |
| `app/commands.rs` | Тонкие Tauri-команды поверх `AppController`. |
| `app/lifecycle.rs` | Запуск Tauri, single-instance, трей, закрытие в трей, регистрация команд, завершение. |
| `config/settings.rs` | Модель настроек, значения по умолчанию, `sanitize`, разбор/нормализация цветов, enum'ы режимов. |
| `config/storage.rs` | Пути (`%APPDATA%`), атомарное сохранение (`write_atomic` с `MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH)` и повторами), ротация трёх бэкапов, загрузка с восстановлением после повреждения (BOM-терпимый парсер, резервная копия `settings.corrupt-<timestamp>.json`). |
| `diagnostics/logging.rs` | `tracing` с двумя reloadable-слоями: консоль и суточный файл; смена уровня на лету; panic hook. |
| `platform/windows.rs` | DPI awareness (Per-Monitor-V2), автозагрузка через HKCU Run, перечисление окон, выбор папки, открытие проводника, версия ОС. |
| `drawing/objects.rs` | Модель объектов (`Object`, `ObjectKind`), `ToolKind`, `CanvasKind`, hit-testing, AABB, трансформации, сериализация снимков. |
| `drawing/geometry.rs` | Точки, прямоугольники, повороты, расстояния до сегментов, полигоны. |
| `drawing/history.rs` | Снимковая история Undo/Redo с лимитом. |
| `drawing/stroke.rs` | Сглаживание указателя, переменная толщина кисти, tap guard, генерация ленты штриха, зерно карандаша. |
| `drawing/text.rs` | `FontStore` (fontdb + fontdue): семейства, метрики, перенос строк, растеризация глифов. |
| `drawing/cache.rs` | `SceneCache` (слои `base` + `objects_layer` + композит), LRU-кэши по байтам (пути, глифы, layout'ы, текст, иконки), revision-штамп. |
| `drawing/dirty.rs` | Объединение/разность dirty-прямоугольников, выбор области для `UpdateLayeredWindowIndirect(prcDirty)`. |
| `drawing/spatial.rs` | Пространственный индекс для hit-test и culling. |
| `drawing/limits.rs` | Общие квоты сцены, текста, точек и DSL (save = load). |
| `drawing/renderer.rs` | Общий рендер сцены и оверлея в `tiny_skia::Pixmap`: штрихи, фигуры, заливки, текст, стикеры, текст/стикеры тайлами, спотлайт, лазер, линейка, сетка, маркеры выделения, курсоры; AVX2/SSE2 swizzle и заливка фона. |
| `drawing/icons.rs` | Векторные иконки панели инструментов (рисуются теми же примитивами tiny-skia). |
| `drawing/engine.rs` | `Engine`: состояние Desktop/панели, жесты (`Gesture`), выделение, текст/стикеры, вид (zoom/pan), команды, рендер активного холста, события движка. |
| `input/pointer.rs` | Разбор координат `lParam`, колесо, GDI-пипетка (`GetPixel`) и захват области экрана в BGRA. |
| `overlay/window.rs` | `LayeredSurface`: DIB-секция 32bpp premultiplied BGRA, prewarm pixmap+DIB, презентация через `UpdateLayeredWindowIndirect` (`prcDirty`) / `UpdateLayeredWindow`, показ/скрытие, стили (`WS_EX_LAYERED`, `TOOLWINDOW`, `NOACTIVATE`, `TOPMOST`, `TRANSPARENT`). |
| `overlay/monitor.rs` | Мониторы (физические координаты, DPI, рабочие области), виртуальный экран, выбор монитора, размещение панели и тулбара. |
| `overlay/interaction.rs` | Чистая политика режимов мыши: захват/пропуск кликов, veil, `WS_EX_TRANSPARENT`, поведение в покое. |
| `overlay/toolbar.rs` | Чистая раскладка панели инструментов (горизонтальная/вертикальная, flyout'ы, слайдер, палитра), hit-testing, рендер панели. |
| `overlay/panel.rs` | Чистая геометрия плавающей панели: зоны (углы/края/шапка/тело), кнопки, resize с ограничениями. |
| `overlay/runtime.rs` | `OverlayRuntime`: окна, оконная процедура, deadline-цикл `MsgWaitForMultipleObjectsEx`, `SetWinEventHook` для цели Above-app, команды, активация/деактивация, трекинг окна, регион-селектор, скрытое окно ввода текста, отрисовка кадров, снимки для экспорта. |
| `export/mod.rs` | План экспорта (область → прямоугольник/размер), рендер в pixmap, PNG/JPEG, предпросмотр (data URL), атомарная запись, сохранение скриншотов. |
| `hotkeys/chord.rs` | `Key`, `Chord`, парсинг/форматирование, сериализация, VK-коды, модификаторы. |
| `hotkeys/actions.rs` | Каталог действий (`CATALOG`), области действия, правила безопасности и зарезервированные Windows комбинации, конфликты. |
| `hotkeys/state.rs` | `HotkeyState`: подавление/пропуск клавиш, защёлки, повторы, Caps Lock intercept/passthrough, `reconcile` с физической клавиатурой. |
| `hotkeys/manager.rs` | Поток хука, `SetWindowsHookExW(WH_KEYBOARD_LL)`, адаптивный watchdog, `RegisterHotKey`-проба, кэш курсоров, канал сигналов. |
| `memory.rs` | Политика памяти: `GlobalMemoryStatusEx`/`GetProcessMemoryInfo`, освобождение тёплых буферов через `LUMA_WARM_RELEASE_MS` (10 мин) и при давлении, `trim_caches`. |
| `perf.rs` | Staged-профилирование кадра (`fingerprint`/`raster`/`copy`/`overlay`/`swizzle`/`present`), p50/p95, dirty-пиксели, пропущенные кадры. |
| `tablet.rs` | Декодирование `POINTER_PEN_INFO` (давление/наклон/ластик/barrel), `TabletPointerState`, palm rejection, `width_factor`. |

## 4. Окна оверлея и слоистые поверхности

### 4.1. `LayeredSurface`

Каждая поверхность — отдельное окно класса `LumaOverlayWindow` со стилями `WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST` (плюс `WS_EX_TRANSPARENT` в режиме Click-through). Внутри:

- DIB-секция `TopDown` 32bpp BGRA (премультиплицированная альфа), создаваемая через `CreateDIBSection` и памяти DC;
- после растеризации в `tiny_skia::Pixmap` пиксели копируются/конвертируются в DIB и отправляются в `UpdateLayeredWindow` (без промежуточной композиции DWM);
- флаг `shown`: `ShowWindow(SW_SHOWNOACTIVATE)`/`SW_HIDE` вызывается только при смене видимости; `SetWindowPos(HWND_TOPMOST, SWP_NOACTIVATE)` — только на переходе активации (не каждый кадр).

Окна создаются на оверлейном потоке и не активируются (`WS_EX_NOACTIVATE`), поэтому фокус остаётся в приложении пользователя; ввод приходит в окна как `WM_MOUSE*`/`WM_MOUSEHWHEEL` благодаря захвату (SetCapture) на время жеста и hit-test по альфе.

### 4.2. Состав окон

- **Scene-поверхности** (`SceneSurface` с ключом `SurfaceKey::Monitor(idx) | Target`): по одной на каждый покрываемый монитор (Fullscreen), либо одна над окном-целью (Above app). Для плавающей панели и выбора области экспорта используются отдельные поверхности (`PanelState`, `region_surfaces`).
- **Toolbar-поверхность** (`Luma Toolbar`) — отдельное окно, всегда интерактивное и поднятое выше scene-поверхностей; пересоздаётся/масштабируется при изменении настроек, перетаскивается за грип.
- **Панель** (`Luma Floating Panel`) — отдельное окно со своим pixmap; перемещение/resize/reposition выполняются на оверлейном потоке, координаты и размер сохраняются в настройки через события `PanelRectChanged`.
- **Скрытое окно ввода текста** (`LumaTextInput`) — создаётся по требованию, когда начинается редактирование текста/стикера; получает `WM_CHAR` и специальные клавиши; подробнее в §7.
- **`LumaDispatcher`** — вспомогательное скрытое окно для таймеров и пробуждения оверлейного потока (`PostMessage(WM_APP_WAKE)`).

Высота Z-порядка: scene-поверхности ниже, панель и тулбар — выше (`assert_overlay_z_order`).

### 4.3. Прозрачность и hit-testing (эмпирически проверенные правила Windows)

Для слоистого окна с `UpdateLayeredWindow` Windows проверяет пиксель под курсором:

- **альфа = 0** — клик проходит сквозь окно в приложение под ним;
- **альфа ≥ 1** — окно получает клик;
- **`WS_EX_TRANSPARENT`** — все клики проходят сквозь окно независимо от альфы.

Отсюда политика `overlay/interaction.rs`:

| Режим | Пиксели фона | Veil (альфа 1/255) | `WS_EX_TRANSPARENT` | Комментарий |
|---|---|---|---|---|
| **Drawing** | прозрачные (0) | да, на всей scene-поверхности | нет | Захватывается весь экран, но фон визуально прозрачен. |
| **Selective** | прозрачные (0) | нет | нет | Захватываются только непрозрачные пиксели аннотаций; фон (backdrop, сетка) отключается. |
| **Click-through** | прозрачные (0) | нет | да | Слой только отображается. |
| **Interactive** | veil | да | нет | Ввод захватывается, движок принудительно переводит инструмент в Select. |
| **Locked** | veil | да | нет | Ввод захватывается, движок игнорирует указатель. |
| Неактивен | — | — | да (скрыт) | Все поверхности скрыты и click-through. |

Veil — пиксели с альфой 1/255: визуально невидимы, но заставляют Windows доставлять мышь в окно. Тулбар живёт в собственном окне и всегда остаётся кликабельным, включая Click-through и Locked.

В `WM_NCHITTEST` окна не возвращают пользовательские значения (обработчик не вмешивается, работает `DefWindowProc`), чтобы не блокировать доставку мыши.

### 4.4. Активация и деактивация

`OverlayRuntime` получает `OverlayCommand::{Activate, Deactivate, Toggle, …}` из канала (пробуждается `PostMessage(WM_APP_WAKE)`). При активации:

1. Определяются целевые мониторы/окно/панель, создаются или переиспользуются поверхности.
2. Применяются режимы взаимодействия, позиционируется тулбар (если позиция `None` — автоцентрирование в рабочей области основного монитора; флаг `auto_center_pending` сбрасывается).
3. Движок получает активный холст (Desktop или Panel), сбрасывает временное состояние (лазер, выделение при необходимости), запускается отложенный рендер.
4. `AppController` в ответ на изменение `active` перестраивает конфигурацию хука (активные шорткаты становятся доступны) и сохраняет намерение `active_intent`.

При деактивации: завершается редактирование текста (коммит), очищаются лазер/жесты, при `clear_on_deactivate` холст очищается (это обратимо через Undo), панель скрывается (если не закреплена), ткани скрываются, `WS_EX_TRANSPARENT` включается для неактивного состояния. `active_intent` и фактическое состояние сверяются в `handle_overlay_event`, поэтому неудачная активация (например, окно-цель исчезло) не оставляет «залипший» хук.

## 5. Движок рисования

`Engine` (`drawing/engine.rs`) — headless-автомат:

- **Холсты**: `Canvas { objects, selected, history, view, clipboard? }` для `CanvasKind::Desktop` и `CanvasKind::Panel`. У каждого своя история и свой вид (zoom/offset). Буфер обмена общий (`clipboard: Vec<Object>`).
- **Объекты** (`objects.rs`): `Stroke`, `Shape`, `Text`, `StickyNote`, `NumberedMarker`, `LaserTrail` (временный), `Freeform`, `Spotlight`, `Ruler`. У всех — id, геометрия/точки, цвет, толщина, непрозрачность, поворот, стиль; hit-testing и AABB с учётом поворота.
- **Координаты**: точки входа приходят в физических пикселях экрана; `screen_to_canvas` учитывает zoom/pan и origin холста (панель). Рендер преобразует canvas → пиксели поверхности и наоборот, поэтому рисование при зуме/панораме корректно (проверено интеграционным тестом `zoomed_drawing_maps_screen_coordinates_to_canvas_and_renders_transformed`).
- **Жесты** (`enum Gesture`): `Freehand`, `Shape`, `Move`, `Resize`, `Rotate`, `Marquee`, `Pan`, `Erase`, `Sticky`, `Spotlight`, `Ruler`, `Freeform`, `Vertex`, `Screenshot`. Каждый знает, как обновляться в `pointer_move` и завершаться в `pointer_up`/`pointer_cancel`. `Freeform` поддерживает клики по углам и drag-скетч (с упрощением RDP), а `Vertex` перетаскивает отдельный угол выбранной freeform-фигуры (поворот запекается в вершины на время жеста, чтобы остальные углы не смещались); валидный черновик коммитится при смене инструмента/деактивации.
- **Выделение**: клик/рамка, маркеры изменения размера (у freeform — 4 серединных, чтобы не перекрывать углы) и поворота; у выбранной freeform-фигуры — круглые маркеры углов (перетаскивание, двойной клик по ребру добавляет угол, Alt+клик удаляет); `cursor_at` подсказывает курсор; во время перетаскивания вызывается `pointer_cancel` при деактивации/смене режима.
- **Текст и стикеры**: `TextEdit { canvas, target: NewText | Existing(id) | Sticky { id }, before_scene, original, caret }`; `text_input_char`, `text_input_key` (Backspace, Delete, стрелки, Home/End, Enter, Esc, Tab-commit). Пустой новый текст отбрасывается; коммит записывает историю; `finish_text_edit` вызывается при смене инструмента, клике мимо, деактивации и Undo/Redo. Стикеры при вводе растут (`auto_growth`).
- **История**: снимки `Vec<Object>` (snapshot) до/после жеста; `history.record(before)`; лимит из `performance.max_undo_steps` (по умолчанию 60) на каждый холст; `undo()`/`redo()` меняют местами снимки и очищают выделение.
- **События движка** (`EngineEvent`): `DocumentChanged { canvas }`, `ViewChanged { canvas }`, `ParamsChanged(ToolParams)`, `TextEditingChanged(bool)`, `Toast(String)`, `ScreenshotCaptured(ScreenshotResult)`. Runtime транслирует их в перерисовку, обновление состояния и параметров инструмента (в том числе изменённых с панели инструментов), снимки экспорта, скриншоты и события UI.
- **Сглаживание** (`stroke.rs`): адаптивный one-euro-подобный фильтр — медленные движения сглаживаются сильнее, быстрые проходят отзывчивее; при `smoothing=0` — сырой ввод. Точки добавляются с минимальным шагом (`mouse.min_point_distance`). Tap guard отбрасывает короткие быстрые штрихи.
- **Кисть**: скорость оценивается по расстоянию между сэмплами; толщина плавно меняется (перо/карандаш/маркер — плоский профиль, кисть — скорость-зависимый).
- **Инструменты**: см. `ToolKind`; `effective_tool()` возвращает Select, когда требуется (Interactive, режим выделения по умолчанию, зажатый модификатор и т. п.).

## 6. Рендеринг и цикл кадров

- **tiny-skia** (CPU, SIMD) рисует сцену в `Pixmap`; общий код `drawing/renderer.rs` используют и оверлей, и экспорт, поэтому картинка на экране и в файле совпадает.
- Порядок слоёв: backdrop (Dim/Paper) → сетка (кроме Selective и экспорта) → объекты → активный жест (preview) → LASER/анимации → оверлей выделения (маркеры, рамка) → курсор-подсказка.
- **Текст** растеризуется fontdue по глифам и блитится в pixmap с учётом трансформаций; перенос строк и выравнивание — в `drawing/text.rs`.
- **Иконки тулбара** — векторные (`drawing/icons.rs`), рисуются в текстуру панели инструментов.
- **Dirty-рендер**: `Engine::take_dirty`, `panel_dirty`, `toolbar_dirty`, `region_dirty`. Кадр перерисовывает только грязные поверхности. Если ничего не изменилось — таймер кадра не взводится (сон).
- **Анимации**: лазер (затухание следа), мигание каретки (530 мс), анимации появления/растворения (в UI — CSS; в оверлее — кадровые обновления по необходимости). Частота кадров задаётся `performance.target_fps` (30/60/120/300) и профилем `performance.mode`: `energy_saver` ограничивает анимацию 30 fps, упрощает эффекты и след лазера и быстрее освобождает память; `balanced` следует `target_fps` и включает адаптивное качество; `max_performance` поднимает потолок до частоты дисплея (до 300 fps), рисует полные эффекты и более плотный след, не пропуская косметические кадры. След лазера батчится по alpha-корзинам (5/12/24), точки сэмплируются с шагом 4/1.5/0.5 px, а перемещение/масштаб/поворот объектов рендерятся динамическим оверлеем без пересборки всего слоя объектов. `frame_ms_ema` — экспоненциальное среднее времени растеризации последнего кадра, показывается в Performance.
- **Курсор**: в Drawing-режиме поверх слоя рисуется собственный курсор-подсказка (кисть/ластик и т. п.), чтобы пользователь видел инструмент; системный курсор при этом не скрывается.

## 7. Ввод текста

Когда движок входит в режим редактирования, runtime создаёт (один раз) скрытое окно `LumaTextInput` (`WS_EX_TOOLWINDOW | WS_EX_TOPMOST`, вне экрана, невидимое) и активирует его:

- форсирование фокуса: `AttachThreadInput` к потоку переднего плана + `SetForegroundWindow`/`SetFocus`, чтобы ввод с клавиатуры шёл в скрытое окно;
- `WM_CHAR` → `Engine::text_input_char` (печать, Enter → перенос строки);
- `WM_KEYDOWN` (Backspace, Delete, стрелки, Home/End, Esc, Tab) → `Engine::text_input_key`;
- хук горячих клавиш получает `set_text_capture(true)`: активные (не глобальные) шорткаты перестают срабатывать и не подавляются, чтобы буквы и `Ctrl+Z` при наборе не перехватывались Luma; глобальные (Hold/Toggle) продолжают работать;
- при завершении редактирования окно скрывается, захват текста снимается, а `finish_text_edit` коммитит или отменяет правку.

## 8. Горячие клавиши

1. **`chord.rs`** — `Key` (F1–F24, буквы, цифры, навигация, NumLock-клавиши и т. д.), `Chord { ctrl, shift, alt, win, key }`, парсинг строк (`"Ctrl+Shift+Z"`), каноническое форматирование, сериализация как строки.
2. **`actions.rs`** — `CATALOG` из 59 действий: id, группа, подпись, описание, область (`Global`/`ActiveOnly`), привязка по умолчанию, признак `holdable`. Здесь же `validate_single` (запрет Win-комбинаций, Ctrl+Alt+Del, Alt+Tab, Ctrl+Esc, Ctrl+Shift+Esc, PrintScreen; глобальные действия требуют модификатора, если основная клавиша не F1–F24/CapsLock/ScrollLock/Pause/PrintScreen) и `validate_bindings` (конфликты; пара Hold/Toggle с одинаковой клавишей разрешена намеренно).
3. **`manager.rs`** — `build_hook_config(settings, mode, overlay_active, watchdog_ms)` собирает живой набор привязок: Hold или Toggle (по режиму), активные — только когда оверлей виден, небезопасные/недоступные отбрасываются. `HotkeyManager` держит поток с `WH_KEYBOARD_LL`; в `ll_keyboard_proc` события идут в `HookRuntime::handle_key` → `HotkeyState::on_key`, который возвращает, надо ли подавить клавишу (return 1). 20-мс таймер выполняет `tick`: смена поколения конфигурации сбрасывает защёлки, текст-захват отпускает активные действия, watchdog (по умолчанию 60 мс) вызывает `reconcile` с `GetAsyncKeyState`.
4. **`state.rs`** — `HotkeyState`: модификаторы (левые/правые варианты), автоповтор не порождает повторных нажатий, точное совпадение модификаторов, отпускание модификатора завершает hold-действия, Caps Lock в `Intercept` подавляется на down и up (состояние ОС не меняется), в `Passthrough` не подавляется (шорткат срабатывает, Caps Lock переключается). `reconcile` отпускает пропущенные key-up, отпускает hold при исчезнувшем модификаторе, обнаруживает нажатия, пропущенные хуком, и синхронизирует модификаторы.
5. **`AppController::on_hotkey_signal`** — диспетчер: Hold/Toggle/TurnOff управляют активацией; остальные действия шлют `OverlayCommand` (Undo, Redo, SelectAll, Copy, Paste, Duplicate, Delete, ClearAll, ToggleGrid, ResetView, ToggleToolbar, SetTool, ToggleClickThrough, CycleMouseMode), быстрый экспорт запускает `spawn_quick_export`.
6. **UI-запись** — при старте записи `set_hotkey_recording(true)` отключает хук (конфигурация с `enabled=false`), страница ловит `keydown` в WebView, формирует комбинацию, валидирует через `validate_hotkey` (чистые правила + `RegisterHotKey`-проба) и сохраняет. Проба `RegisterHotKey(None, PROBE_ID, …)` сразу освобождает регистрацию; код 1409 трактуется как «занято другим приложением».

## 9. Режим Above app

`platform::windows::list_windows` перечисляет видимые окна с заголовком (пропуская собственные и служебные), возвращает hwnd, заголовок, процесс, размеры. Выбранное окно сохраняется в `overlay.target` (hwnd, title, process). В активном состоянии runtime раз в `window_tracking_interval_ms` (по умолчанию 33 мс) читает `GetWindowRect` цели:

- если окно существует и видимо — поверхность перемещается/масштабируется под его физический прямоугольник, содержимое перерисовывается;
- если окно свёрнуто/скрыто/уничтожено — оверлей деактивируется (событие `State` с `active=false`, `target_ok=false`).

## 10. Выбор области экспорта

`begin_region_selection` шлёт `OverlayCommand::BeginRegionSelection`: runtime создаёт на каждом мониторе затемняющую поверхность (`region_surfaces`) с «дыркой» под текущим прямоугольником и подписью размеров; указатель тянет прямоугольник, правый клик или Esc отменяют. По отпускании создаётся `OverlayEvent::RegionSelected(ExportRegion)` → `AppController` записывает регион и `export.scope = selected_region`, сохраняет настройки и шлёт `luma://settings`. Экран при этом может быть неактивен — слой выбора работает как отдельный временный режим.

## 11. Плавающая панель

- Геометрия и зоны — `overlay/panel.rs` (чистые функции): шапка, кнопки pin/close, края/углы для resize, тело.
- `PanelSettings { x, y, width, height, opacity, pinned, show_chrome }`; при `None` панель центрируется в рабочей области основного монитора; позиция зажимается в виртуальный экран (`monitor.rs`), минимальный размер ограничен.
- Содержимое рисуется в отдельной поверхности с собственным pixmap; фон панели — скруглённая подложка с `opacity`, шапка с кнопками.
- **Pinned**: панель остаётся видимой после деактивации оверлея в режиме click-through (не мешает работать), булавка переключается кнопкой в шапке; закрытие (крестик) скрывает панель.
- События `PanelRectChanged` / `PanelPinnedChanged` обновляют настройки и UI.

## 12. Экспорт

`export/mod.rs`:

1. **План** (`plan_*`): для `AllDisplays` — объединённый виртуальный экран всех мониторов (физические пиксели, поддержка отрицательных координат); для `SelectedRegion` — прямоугольник региона (проверка размеров); для `PanelContent` — прямоугольник панели. Масштаб `scale` (0.25–4) умножает выходные пиксели, но не координаты холста. Слишком большие размеры отклоняются с понятной ошибкой.
2. **Рендер**: создаётся `Pixmap` итогового размера; для каждого холста/поверхности вызывается общий рендер без UI-элементов (сетка, маркеры выделения, лазер, veil в экспорт не попадают). Для PNG с прозрачностью фон остаётся прозрачным; при выключенной прозрачности или для JPEG пиксели композируются над matte-цветом.
3. **Кодирование**: PNG (RGBA8 straight alpha) или JPEG (quality 40–100). Имя `Luma-YYYYMMDD-HHMMSS.ext`; запись во временный файл рядом с целевым и атомарный rename; при необходимости — открыть проводник с выделенным файлом (`explorer /select,`).
4. **Предпросмотр** (`export_preview`): тот же рендер с ограничением до 720px по большей стороне, PNG в data URL, реальные выходные размеры и оценка размера файла.
5. **Скриншот** (`Screenshot Region`): `input/pointer.rs` копирует прямоугольник экрана через GDI (`BitBlt` из экранного DC) в BGRA и сохраняет PNG `Luma-Screenshot-YYYYMMDD-HHMMSS.png` в папку экспорта; UI получает `luma://screenshot-captured`.

## 13. Состояние приложения, настройки, логи

- **`AppController`** (`app/state.rs`) создаётся до Tauri: `logging::init`, загрузка настроек (`config/storage.rs`), загрузка шрифтов (`FontStore`), запуск `HotkeyManager`, запуск оверлея (`spawn_overlay`), потоки-диспетчеры, saver. Затем `attach_app` и регистрация в Tauri.
- **Обновление настроек**: `update_settings(incoming)` → `sanitize()` → при необходимости `set_launch_at_startup` (HKCU Run) → `log.apply` (смена уровня/файла) → замена настроек, `mark_save` → при изменении хоткеев/режима/watchdog `refresh_hook_config` → `OverlayCommand::ApplySettings` в оверлей → `luma://settings` в UI.
- **Обратная связь из оверлея**: `OverlayEvent::{State, ParamsChanged, Toast, ScreenshotCaptured, RegionSelected, PanelRectChanged, PanelPinnedChanged, ToolbarMoved, QuickExportRequested}`. `State` обновляет runtime-снимок, синхронизирует `active_intent`, сохраняет изменение режима мыши, выбранного на оверлее, и шлёт `luma://state`. `ParamsChanged` переносит изменения инструмента/цвета/толщины/палитры в настройки.
- **Хранилище**: JSON с BOM-терпимым чтением; при синтаксической ошибке оригинал сохраняется как `settings.corrupt-<timestamp>.json`, возвращаются значения по умолчанию; неизвестные поля игнорируются; отсутствующие заполняются `default`; значения зажимаются в допустимые диапазоны (`sanitize`). Запись — `write_atomic` (уникальный временный файл, `sync_all`, `MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH)` с повторами) и ротация трёх последних бэкапов.
- **Логи**: `tracing_subscriber` с `reload`-слоями; при смене уровня оба слоя обновляются без перезапуска. Файлы — `luma.log.YYYY-MM-DD` в `%LOCALAPPDATA%\Luma\Luma Overlay\data\logs`. Panic hook пишет в лог и `panic.log`.
- **Трей и жизненный цикл**: меню «Open Luma», «Start / Stop drawing», «Select export region…», «Quit Luma»; левый клик по иконке открывает окно. Закрытие окна при `close_to_tray` скрывает его; выход из трея/`quit_app` вызывает `shutdown()` (останавливает поток хука, оверлей, сохраняет настройки). `tauri-plugin-single-instance` поднимает окно существующего экземпляра.

## 14. Интерфейс (ui/)

- `index.html` — каркас: сайдбар с навигацией, кастомная строка заголовка (`data-tauri-drag-region`), контейнер вида, тосты, модальные окна.
- `styles.css` — дизайн-система Draft Light (минеральный холст, фарфоровые листы, хвойная боковая панель и hero, лаймовые метки; Unbounded + Golos Text из `ui/fonts/`): CSS-переменные для светлой/тёмной/системной/кастомной темы, акцент, масштаб интерфейса (`--ui-scale`), радиусы, анимации (отключаемые), адаптивная сетка карточек, стили переключателей, сегментов, слайдеров, списков окон, предпросмотра экспорта.
- `icons.js` — набор SVG-иконок интерфейса (`window.ic`).
- `core.js` — чистые функции (темы, контраст WCAG, форматирование, поиск, навигация), покрытые Node-тестами.
- `app.js` — одностраничное приложение без фреймворка: состояние `S` (settings, boot, runtime, reports, validations, preview, …), `render(view)` для 11 страниц, делегированные обработчики (`data-click`, `data-set`), запись горячих клавиш, работа с предпросмотром/экспортом, живое обновление значений по событиям `luma://state`, `luma://settings`, `luma://toast`, `luma://params`.
- Страницы: **Overview** (Start/Stop drawing, активация/отображение/шорткат, режимы мыши, статистика холста, кнопки Undo/Redo/Select all/Delete/Copy/Paste/Duplicate/Clear, быстрые инструменты), **General**, **Language** (13 языков + системный), **Overlay** (режим отображения, мониторы, backdrop, цель Above app, настройки панели, тулбар, очистка при закрытии), **Drawing** (инструмент по умолчанию, цвет, толщина, непрозрачность, наконечник, кисть, заливка, скругление, полигон, сглаживание, шрифт/размер/жирность/выравнивание, сетка, недавние цвета, планшет), **Mouse & Touchpad** (5 режимов, колесо, зум, панорама, tap guard, шаг точек, диапазон зума), **Hotkeys** (вкл/выкл, Caps Lock, запись и валидация для всех действий, сброс), **Appearance** (тема/акцент/кастомные цвета, масштабы, радиус, анимации, ориентация/прозрачность/позиция тулбара с мини-превью, быстрые действия), **Performance** (FPS, история, живые метрики), **Export** (формат, область, регион, масштаб, качество JPEG, прозрачность/matte, папка, предпросмотр, экспорт), **Advanced** (логи, watchdog, трекинг окна, диагностика, самопроверка, сброс всех настроек).

## 15. Ключевые инварианты и ограничения

- Окна оверлея, `Engine`, поверхности и `OverlayRuntime` трогает только оверлейный поток; UI-поток общается с ним через `crossbeam_channel`.
- `show_topmost`/`SetWindowPos` не вызываются в цикле кадров — только при смене видимости/активации.
- Любая активация/деактивация проходит через `request_activate`/`request_deactivate` → `active_intent` + `refresh_hook_config`; фактическое состояние сверяется по событиям, поэтому рассинхрон невозможен дольше одного цикла событий.
- Пока идёт редактирование текста, активные шорткаты не срабатывают и не подавляются; Hold/Toggle продолжают работать.
- Защищённый контент (UAC secure desktop, DRM/protected content, эксклюзивный fullscreen) и окна с более высокими привилегиями не перекрываются/не получают ввод от неповышенного процесса — это ограничение Windows, а не логики приложения.
- Лупа (Magnifier) в 1.0.0 отсутствует; в коде нет её заглушек.

## 16. Изменения в 1.0.1

Раздел описывает подсистемы, добавленные в 1.0.1. Базовые принципы (§1–15) не изменились: ядро на Rust, Tauri только для окна настроек, вся отрисовка оверлея — нативные слоистые окна.

### 16.1. Новые модули

| Модуль | Назначение |
|---|---|
| `i18n/mod.rs` + `locales/*.json` | Каталог из 13 локалей (67 ключей), встроенных `include_str!`; `resolve`, `translate`, `messages`, `bundle`, `normalize_code`, `langid_to_code`. `LANGID` берётся через `GetUserDefaultUILanguage` (Win32). |
| `app/cli.rs` | Разбор флагов `--autostart`, `--minimized`, `--no-ui`, `--selfcheck`, `--portable`, `--wizard`, `--version`, `--help`; `portable_mode()` (флаг или `cfg!(feature = "portable")`). |
| `app/selfcheck.rs` | 7 проверок (`hook`, `webview`, `autostart`, `config`, `hotkeys`, `fonts`, `dpi`), чистые функции `evaluate_autostart`, `evaluate_hotkeys`, `summarize`; `run(&AppController)`, запись `selfcheck-report.txt`. |
| `session/mod.rs` | Модель `.luma` (`SessionData`, `SessionCanvas`, `SessionMeta`), `SessionStore`: атомарное сохранение, список, загрузка с валидацией, удаление с защитой от выхода из папки, автосохранение/`recovery_candidate`. |
| `drawing/dsl.rs` | Парсер Text-to-Shape DSL: `line/arrow/rect/roundrect/circle/ellipse/triangle/polygon`, опции `#hex`, `w=`, `r=`, `sides=`, `fill`, комментарии `#`, ошибки с номером строки, лимит 500 фигур. |
| `drawing/color.rs` | Преобразования sRGB → HEX / `rgb()` / `hsl()`, `parse_formats` для копирования форматов цвета. |
| `src-tauri/installer-hooks.nsh` | NSIS-хуки: `NSIS_HOOK_POSTINSTALL` (автозапуск с `--autostart`, если не `/NOAUTOSTART`; запуск приложения, если не `/NORUN`), `NSIS_HOOK_PREUNINSTALL` (остановка процесса, удаление записи Run, `/PURGEDATA`). |

### 16.2. Версионирование и миграция

- `SETTINGS_VERSION = 2`. `AppSettings::from_json_value(Value) -> (AppSettings, migrated)` — читает `version` (по умолчанию 1), десериализует с `serde(default)`, для `from_version < 2` без явного `first_run_done` выставляет `true`, затем `sanitize()`.
- `SettingsStore::load` возвращает `LoadOutcome::{Fresh, Loaded, Migrated{from}, Recovered{backup}}`; `AppController::bootstrap` при `Migrated` пишет лог и пересохраняет файл, при `Fresh` создаёт `settings.json` (в т.ч. в портативном режиме рядом с exe).
- `reset_all_settings` сохраняет `ui_language` и ставит `first_run_done = true`.

### 16.3. Портативный режим и пути

- `AppController::bootstrap(cli)` вычисляет `portable = cli.portable_mode()`.
  - Портативный режим: `SettingsStore::new(<exe_dir>/settings.json)`, логи в `<exe_dir>/logs`, сессии в `<exe_dir>/sessions`.
  - Обычный: `%APPDATA%\Luma\Luma Overlay\config\settings.json`, логи `%LOCALAPPDATA%\Luma\Luma Overlay\data\logs`, сессии `<config_dir>/sessions`.
- `logging::init_in(log_dir, level, file)` позволяет задать папку логов; `logging::init` оставлен как обёртка.

### 16.4. Автозапуск

- `win::autostart_command()` → `"<current_exe>" --autostart`.
- `autostart_entry()` читает `HKCU\...\Run\LumaOverlay`; `autostart_matches_current()` сравнивает без учёта регистра; `ensure_autostart_entry(true)` перезаписывает отсутствующую/устаревшую запись (вызывается при старте, если `launch_at_startup` включён) и возвращает `true`, если запись была битой.
- `update_settings` при изменении `general.launch_at_startup` вызывает `set_launch_at_startup`; при ошибке значение откатывается и показывается тост.
- Самопроверка: `evaluate_autostart(enabled, entry, expected)` → `ok`/`warn` (лишняя запись при выключенной настройке)/`fail` (включено, но записи нет или путь другой).

### 16.5. i18n

- Поток: `bootstrap.i18n` → `S.i18n/S.lang/S.languages` в JS; `t(key, fallback)` в `ui/app.js`; `viewLabel(id)` маппит `home → nav.overview`.
- Смена языка: `applyLanguage(code)` → `update_settings` → `AppController::update_settings` замечает изменение `general.ui_language`, обновляет `i18n_text` (`i18n::bundle`) и вызывает `refresh_tray()` (`tray.set_menu` с новым `Menu`); UI вызывает `get_i18n`, обновляет словарь и перерисовывает страницу/мастер. Перезапуск не требуется.
- Трей: `build_tray_menu(app, language)` в `app/lifecycle.rs`; пункты `open/toggle/region/selfcheck/quit`; «selfcheck» запускает проверку, эмитит `luma://selfcheck` и показывает окно.

### 16.6. Мастер первого запуска, палитра, модальные окна (ui/app.js)

- `S.wizard = { step, note }`; `openWizard()`, `closeWizard(markDone)`, `renderWizard()`. `render()` после перерисовки страницы вызывает `renderWizard()`, если мастер открыт (это же происходит при записи клавиши через `render(true)`). Мастер не закрывается кликом по фону и Escape; только Skip/Finish/Start.
- Шаг активации: `data-click="wizard-mode"` → `applySettingNow("overlay.activation_mode", mode)`; запись клавиши — `startRecording(action, { wizard: true })`, результат `finishRecording` записывает одну и ту же комбинацию в `hold_activate` и `toggle_activate`, а предупреждения/ошибки показывает в `S.wizard.note`. В `finishRecording` при `wizard` устанавливаются обе привязки; при `unavailable` привязка не меняется.
- Шаг автозапуска: `applySettingNow("general.launch_at_startup", on)` (реальная запись в реестр через backend).
- Шаг «Готово»: `closeWizard(true)` (сохраняет `first_run_done = true`), кнопка «Начать рисование» дополнительно вызывает `set_active(true)`.
- Палитра: `openPalette()`/`closePalette()`/`paletteRun(id)`/`paletteResults(query)`/`fuzzyScore()`; команды строятся динамически (`paletteCommands`) из `NAV`, `TOOLS`, `MOUSE_MODES`, `S.languages` и действий; история — `localStorage["luma.palette.history"]` (до 10 id). Глобальный `keydown` (capture) обрабатывает `Ctrl/Cmd+K`, `↑/↓`, `Enter`, `Esc`, пока палитра открыта. Клик по фону закрывает её (`closePalette` через общий обработчик `[data-modal-backdrop]` → `closeModal`).
- Сессии: `saveSessionNow()`, `openSessionsModal()` (список + Load/Delete + папка), `recoveryBannerHtml()` в Overview, `restore-recovery`/`discard-recovery`. После загрузки `luma://state` обновляет счётчики.
- DSL: `openDslModal()`, `applyDslFromModal()` → `invoke("create_dsl_shapes", { text })`; ошибки парсера выводятся в `#dsl-error`, модальное окно остаётся открытым.
- Самопроверка: `runSelfCheck(reveal)` → `invoke("run_self_check")`; `renderSelfCheckReport(report)` в `renderAdvanced`; трей-событие `luma://selfcheck` обновляет `S.selfcheck`.
- Язык: `renderLanguage()` — сетка карточек `system` + 13 языков; `applyLanguage(code)`.
- Цвета: `copyColorFormat(kind)` → `color_formats` → `copy_clipboard`.

### 16.7. Движок и история

- `ToolParams.history_memory_bytes` = `performance.history_memory_mb * 1 MiB`; `Canvas::new(kind, limit, budget)` создаёт `History::with_budget`.
- `History` хранит `undo_stack`/`redo_stack`, лимит шагов и бюджет памяти. `estimate_scene_bytes()` оценивает размер снимка (базовый размер `Object` + точки штрихов/freeform + строки текста/стикеров/меток). `trim_stack()` удаляет самые старые снимки, пока не выполнены оба ограничения; единственный снимок сохраняется всегда. `set_limit`/`set_memory_budget` подрезают оба стека сразу; `memory_used()` — приблизительный объём.
- `Engine::apply_dsl(text)` — парсит документ, конвертирует `DslShape` в `Object(Shape)` текущего цвета/толщины/заливки, добавляет все фигуры одной транзакцией (`history.record(before)`), выделение сбрасывается. При ошибке парсинга холст и история не меняются. Runtime перед вызовом завершает активный текстовый ввод штатным путём `handle_engine_events`, затем шлёт `OverlayCommand::ApplyDsl { text, reply }`.
- `Engine::export_session(name, ts) -> SessionData` — чистое чтение (не завершает редактирование текста и жесты, чтобы автосохранение не мешало вводу); `import_session(&SessionData)` — валидирует, записывает прежнюю сцену каждого холста в историю (загрузка обратима через Undo), заменяет объекты, восстанавливает `view` (zoom/offset с клампингом), `next_id` (не меньше max+1), `next_marker`, активный холст.

### 16.8. Overlay runtime

- Новые команды: `OverlayCommand::ExportSession { reply }`, `ImportSession { data, reply }`, `ApplyDsl { text, reply }`; методы `OverlayHandle::{export_session, import_session, apply_dsl}` с таймаутом. `ImportSession`/`ApplyDsl` после успеха поднимают `revision`, ставят dirty-флаги и `force_flush`, чтобы кадр и состояние ушли сразу.
- `flush_now` обёрнут в `std::panic::catch_unwind(AssertUnwindSafe(flush_now_inner))`: при панике растеризатора (например, debug-assert `tiny-skia` на вырожденном пути) пишется `error!`, dirty-флаги сбрасываются, кадр пропускается, поток продолжает обработку сообщений. Это устраняет аварийное завершение процесса из-за паники внутри `extern "system"` WndProc.

### 16.9. AppController, команды, трей

- Новые поля `AppController`: `cli`, `portable`, `sessions: SessionStore`, `i18n_text: RwLock<I18nBundle>`, `recovery: Mutex<Option<(SessionMeta, SessionData)>>`, `autosave_rev: Mutex<Option<(u64, bool)>>`.
- Поток `luma-autosave` (раз в 3.5 с) вызывает `autosave_tick()`: сравнивает `runtime.revision` с прошлым, читает `export_session()` (таймаут 1.5 с), при наличии объектов пишет `autosave.luma` с `clean=false`, при опустевшем холсте удаляет автосохранение; если в памяти ещё есть невосстановленный `recovery`-кандидат, не перезаписывает его. `autosave_tick` пропускается после `quitting = true`.
- `shutdown()` перед остановкой оверлея вызывает `finalize_autosave()` — пишет `clean=true` (или удаляет пустой автосохранение), затем сохраняет настройки и завершает потоки. Поэтому после штатного выхода предложение восстановления не появляется, а после kill/паники (`clean=false`) — появляется.
- Новые Tauri-команды (`app/commands.rs`): `get_i18n`, `run_self_check`, `copy_clipboard`, `color_formats`, `create_dsl_shapes`, `save_session`, `list_sessions`, `load_session`, `delete_session`, `get_recovery`, `restore_recovery`, `discard_recovery`, `open_log_file`, `collect_diagnostics_report`. Блокирующие (сессии, DSL, отчёт) выполняются в `spawn_blocking`.
- `BootInfo` расширен полями `i18n`, `first_run`, `portable`, `recovery`; `PathsDto` — `sessions_dir`, `portable`; `DiagnosticsDto` — `portable`, `webview2`, `dpi_awareness`, `autostart`, `autostart_ok`, `autostart_expected`, `language`, `language_resolved`.
- `lifecycle::run()`: разбирает `CliOptions` до старта Tauri; `--version`/`--help` печатают и выходят; `--selfcheck` поднимает `AppController`, запускает проверки, печатает/пишет отчёт и выходит с кодом 0/1/2 без создания окон; `hide_main()` (`--autostart`/`--minimized`/`--no-ui`) скрывает главное окно после старта. Трей строится из `build_tray_menu(app, language)`.

### 16.10. Win32-добавления (`platform/windows.rs`)

- `autostart_command`, `autostart_entry`, `autostart_matches_current`, `ensure_autostart_entry` — работа с HKCU Run (`RegGetValueW`/`RegSetValueExW`/`RegDeleteValueW`).
- `set_clipboard_text` — `OpenClipboard`/`EmptyClipboard`/`GlobalAlloc`/`GlobalLock`/`SetClipboardData(CF_UNICODETEXT)`/`CloseClipboard`; при ошибке память освобождается через `GlobalFree` (extern-импорт из `kernel32`, т.к. обёртка отсутствует в `windows` 0.62).
- `webview2_version` — чтение `pv` из ключей EdgeUpdate (HKLM WOW6432Node, HKLM, HKCU) с запасным поиском папки `EdgeWebView\Application`.
- `dpi_awareness_name` — `GetThreadDpiAwarenessContext`/`GetAwarenessFromDpiAwarenessContext`.
- Используются новые фичи крейта `windows`: `Win32_Globalization`, `Win32_System_DataExchange`, `Win32_System_Memory`, `Win32_System_ProcessStatus`.

### 16.11. Зависимости

Новых сторонних крейтов в 1.0.1 **не добавлено** (только новые фичи уже подключённого `windows`). Criterion/бенчмарки и сетевые крейты не подключались, так как соответствующие возможности (бенчмарки, auto-update) в релиз 1.0.1 не вошли.

### 16.12. Ограничения архитектуры 1.0.1

- Файл `ui/app.js` остаётся единым IIFE без сборщика; локализация покрывает только поверхности, перечисленные в `docs/LOCALIZATION.md`.
- Полноценные слои/профили/запись сессии/магнифер требовали бы изменения модели `Canvas`/`Object` и не добавлялись, чтобы не ломать формат `.luma` и совместимость.
- Автосохранение использует тот же поток, что и `export_session` (команда в оверлейный поток), и не блокирует UI; при занятом оверлейном потоке дольше 1.5 с тик пропускается без ошибки.

### 16.13. Escape — встроенный выход из режима

- `HookConfig.escape_exit` выставляется в `build_hook_config_for(settings, mode, overlay_active, region_selecting, watchdog_ms)` равным `overlay_active || region_selecting` (в том числе когда пользовательские хоткеи выключены `settings.enabled = false`; `build_hook_config` — обёртка с `region_selecting = false`). `AppController::refresh_hook_config` читает `runtime.region_selecting` и вызывается также при изменении `region_selecting` в `OverlayEvent::State`. Сигнал `ToggleOff` обрабатывается, если `active || region_selecting`. Это гарантирует отмену выбора области экспорта по Escape даже при неактивном оверлее (селектор — модальный контекст верхнего уровня).
- `HookRuntime::handle_key`: при `cfg.escape_exit && !text_capture && vk == 0x1B` событие обрабатывается через `HotkeyState::on_key` с синтетическим `escape_exit_spec()` (`HotkeyAction::ToggleOff`, plain `Escape`, `suppress: true`): нажатие и авто-повтор подавляются, отпускание тоже; при `text_capture` ветка пропускается, и Esc доставляется скрытому окну ввода (завершение редактирования текста).
- Сигнал `ToggleOff pressed` в `AppController::on_hotkey_signal` отправляет `OverlayCommand::Escape` (а не немедленный `request_deactivate`, как было раньше для пользовательской клавиши «Turn off overlay»).
- `OverlayRuntime::escape_pressed` вызывает чистую функцию `overlay::interaction::escape_outcome(active, region_selecting, mode, mode_before_locked) -> EscapeOutcome { Ignore, CancelRegion, Unlock(target), Deactivate }`:
  - `region_selecting` (приоритет №1, независимо от `active`) — `CancelRegion`;
  - неактивный оверлей — `Ignore`;
  - `Locked` — `Unlock(mode_before_locked)` (с защитой: никогда не Locked/Click-through, иначе Drawing), оверлей остаётся активным, показывается тост `Unlocked · <режим>`;
  - остальные активные режимы — `Deactivate`.
- `mode_before_locked` обновляется в `set_mouse_mode` при входе в Locked (если вход был из Click-through — берётся последний не-Click-through режим `mode_before_clickthrough`); при старте в режиме Locked поле инициализируется Drawing.
- UI (`ui/app.js`): при открытом мастере и нажатии Escape вызывается `closeWizard(true)` (аналог «Пропустить настройку»); если идёт запись клавиши, первое нажатие обрабатывается обработчиком записи (отмена записи). Палитра и остальные модальные окна закрывались по Escape и раньше. В примечание раздела Mouse & Touchpad добавлено описание поведения Esc.

### 16.14. Смена дисплея, DPI, системных настроек и сон/пробуждение

- `queue_display_resync()` (вызывается из `WM_DISPLAYCHANGE`/`WM_DPICHANGED` на поверхностях и диспетчере, `WM_SETTINGCHANGE` на диспетчере и при resume из `WM_POWERBROADCAST`):
  1. Перечитывает список мониторов (`enumerate_monitors`) и `virtual_screen`.
  2. Вызывает `apply_settings(текущие настройки)` (тема, параметры движка, тулбар).
  3. Если открыт выбор области — отменяет его (`finish_region_selection(None)`), т.к. region-поверхности построены под старую раскладку.
  4. Явно вызывает `sync_scene_surfaces()` + `sync_surface_styles()` — создаёт поверхности для новых мониторов, изменяет прямоугольники существующих, удаляет лишние (раньше `apply_settings` не видел изменения списка мониторов, т.к. настройки не менялись — исправленный дефект).
  5. Пересчитывает прямоугольник плавающей панели (`panel_rect_from_settings`, зажим в новую рабочую область) и `sync_panel_window()`.
  6. Пересобирает раскладку тулбара (`rebuild_toolbar_layout`) при активном/показанном тулбаре.
  7. Помечает всё dirty, `force_flush = true`, постит `WM_APP_WAKE`.
- `on_dispatcher`:
  - `WM_POWERBROADCAST`: `PBT_APMSUSPEND (0x0004)` → `engine.pointer_cancel()` + `ReleaseCapture()`, чтобы не осталось зависшего жеста/захвата; `PBT_APMRESUMECRITICAL/SUSPEND/AUTOMATIC (0x0006/0x0007/0x0012)` → `queue_display_resync()`, `assert_overlay_z_order()`, пометка всех поверхностей dirty.
  - `WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE` → `queue_display_resync()`.
- Ограничение: сон/пробуждение и смена дисплея вручную в этой сессии не проверялись (см. `TESTING.md`).

### 16.15. Ремедиация по полному аудиту (2026-12-19)

- **Окно настроек и WebView2:** `tauri.conf.json` больше не содержит статических окон (`windows: []`); `lifecycle::ensure_main_window()` создаёт окно `main` из встроенной `WindowConfig` по требованию (первый показ из трея/меню/второго экземпляра). При закрытии в трей (`CloseRequested` или `hide_main_window`) окно уничтожается (`destroy()`), а `RunEvent::ExitRequested` с `code == None` подавляется через `prevent_exit()` пока `close_to_tray && !quitting`. Это освобождает процессы WebView2 в трее; `show_main_window()` пересоздаёт окно.
- **Каналы и потоки:** `overlay/runtime.rs` — `crossbeam_channel::bounded(1024)` для команд и `bounded(2048)` для событий (`EventTx::send` = `try_send`), `OverlayHandle::send` неблокирующий, при переполнении `Quit` идёт напрямую через `WM_APP_FORCE_QUIT`; `hotkeys/manager.rs` — `bounded(512)` для сигналов, `HookShared.stop_requested`, `shutdown()` с join-тайм-аутом. `concurrency.rs` содержит `join_with_timeout` и `ShutdownSignal` (Condvar); `AppController` хранит `workers: Vec<JoinHandle>` и `shutdown_signal`, `shutdown()` будит/джойнит воркеры (events, hotkey-dispatch, settings-saver, autosave, fonts) с общим бюджетом 400 мс, затем сохраняет настройки, финализирует autosave (500 мс) и останавливает overlay (700 мс).
- **GDI/поверхности:** `overlay/window.rs` — RAII `DibSection` (CreateCompatibleDC → CreateDIBSection → SelectObject с очисткой на любой ошибке; Drop возвращает старый bitmap, удаляет DIB/DC), `LayeredSurface::create` выделяет Pixmap и DIB до создания HWND, `resize() -> Result<bool,String>` транзакционный (новые Pixmap+DIB → commit → старый DIB в Drop), `present()` пишет RGBA→BGRA напрямую в DIB (без третьего `Vec<u8>`).
- **Шрифты:** `FontStore::new()` не сканирует систему (OnceLock<FontDatabase>); `preload()`/`families()` инициализируют базу, `families_if_loaded()` не блокирует; `AppController::bootstrap` запускает воркер `luma-fonts`, эмитит `luma://fonts-loaded`; UI догружает список через `list_fonts` при открытии Drawing.
- **Метрики:** `perf.rs` (`PerfTracker`, `PerfSnapshot`) — окно 240 сэмплов, FPS за 1 с, p50/p95 кадра и задержки ввода, время активации; `OverlayRuntimeState.perf` и `DiagnosticsDto.perf`; UI показывает их в Performance и Advanced.
- **Сессии/настройки:** `SessionStore::resolve` канонизирует существующий файл/родителя (или лексически нормализует путь) и принимает только прямого ребёнка `self.dir`; лимиты `MAX_SESSION_FILE_BYTES=32 MiB`, `MAX_SESSION_OBJECTS=50k`, `MAX_TEXT_BYTES=200 KiB`, `MAX_COORD_ABS=1e7`; `list_sessions`/`load_session`/`delete_session` — async `spawn_blocking`; запись сессий через `config::storage::write_atomic` (уникальный temp + `sync_all` + rename). Повреждённые настройки копируются в уникальный `settings.corrupt-<ms>[-n].json`, UI получает `settings_recovered`/`settings_backup` и показывает баннер.
- **Прочее:** `diagnostics/logging.rs` — `LogHandle::current_log_file()` ищет самый свежий `luma.log.*` (fallback — ожидаемое UTC-имя на сегодня), `panic_log` отдельно; `export/mod.rs` — `MAX_EXPORT_PIXELS=64_000_000`; `drawing/history.rs` — общий бюджет undo+redo, один `drain` на трим; `overlay/runtime.rs` — `Utf16InputState` для суррогатных пар `WM_CHAR`, `focus_loss_commits` для `WM_KILLFOCUS(NULL)`, `power_action`/`is_display_resync_message`; `platform/windows.rs` — `explorer_executable()` из `GetWindowsDirectoryW`; `installer-hooks.nsh` — PowerShell ищет процесс по точному `$INSTDIR\luma-overlay.exe` через `$env:LUMA_UNINSTALL_EXE`.
- **Фронтенд:** `ui/core.js` (чистые функции для Node-тестов), `ui/app.js` — `localizeTree`/`MutationObserver`, фразовые ключи, `tf()`, `localizeBackendText()`, баннеры настроек/сессий, `data-live` перф-метрики, `list_fonts`, `luma://fonts-loaded`; CSP-совместимость подтверждена E2E (0 нарушений).

## 17. Изменения 1.2.0–1.2.1

### 17.1. Рендер и слоистый кэш

- `Engine::render_active` строит кадр из слоистого `SceneCache` (`drawing/cache.rs`): долгоживущий слой `base` (фон + сетка) и слой `objects_layer` (объекты сцены) с композитом в выходной pixmap. Инвалидация — по счётчику ревизий сцены и отпечаткам настроек вместо полного хеширования объектов каждый кадр.
- Динамические оверлеи (живой smooth-штрих, лазер, подсветка выделения, предпросмотр spotlight, region selector) обновляются по dirty-прямоугольникам (`drawing/dirty.rs`) и презентуются через `UpdateLayeredWindowIndirect` с `prcDirty`; полный кадр перерисовывается только при смене сцены/настроек.
- `drawing/renderer.rs` использует AVX2 при наличии (`is_x86_feature_detected!`) с SSE2/scalar fallback: точечный swizzle RGBA→BGRA (включая hit-veil), SIMD-заливка фона, non-temporal stores для больших буферов. Тесты проверяют эквивалентность SIMD/scalar.
- Живой smooth-штрих строится инкрементально (без пересборки всего пути на каждое движение), spotlight-предпросмотр не отключает кэш сцены, `drawing/spatial.rs` ускоряет hit-test и culling. LRU-кэши ограничены по байтам и очищаются по политике памяти.

### 17.2. Событийный цикл и Win32

- Поток оверлея использует `MsgWaitForMultipleObjectsEx` с абсолютными дедлайнами (`MsgWaitForMultipleObjectsEx` + ближайший срок) — без `WM_TIMER`/`SetTimer` и холостых пробуждений. В простое поток спит до сообщения; health-check хоткеев идёт с адаптивным интервалом (20 мс при активном/зажатом вводе, 1 с в простое).
- Для Above-app цели установлен `SetWinEventHook` (события перемещения/размера/скрытия/уничтожения окна) с медленным fallback-опросом на случай недоступности хука.
- Кэш `HCURSOR`, пассивная обработка сообщений вне планировщика кадров, дедупликация state-событий, `SmallVec` и переиспользуемые scratch-буферы снижают аллокации в горячих путях.

### 17.3. Память

- `memory.rs` периодически проверяет `GlobalMemoryStatusEx`/`GetProcessMemoryInfo`; при давлении памяти и после `LUMA_WARM_RELEASE_MS` (по умолчанию 10 минут) тёплые полноэкранные буферы и кэши освобождаются (`trim_caches`), при следующей активации prewarm восстанавливает pixmap/DIB и горячие layout'ы.

### 17.4. Хранилище и обновления

- `config::storage::write_atomic` пишет уникальный временный файл, вызывает `sync_all`, затем `MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH)` с повторами; хранятся три последних бэкапа настроек. Повреждённый файл сохраняется как `settings.corrupt-<timestamp>.json`.
- Манифест обновления (`latest.json`) подписывается Ed25519 и содержит обязательные `sha256`, `size` и `not_after_unix_ms`; просроченный или подделанный манифест отклоняется до скачивания пакета. `UPDATE.exe` проверяет подпись, SHA-256 и размер, делает резервную копию и откатывается при ошибке; установленный `UPDATE.exe`/`UNINSTALL.exe` проверяются через `WinVerifyTrust` с пиннингом отпечатка издателя.

### 17.5. Планшет и быстрые действия

- `tablet.rs` вынесен из runtime/engine: декодирование `POINTER_PEN_INFO` (давление `PEN_MASK_PRESSURE = 0x1`, наклон, флаги eraser/inverted/barrel), `TabletPointerState` (владелец контакта, временный ластик, hover), palm rejection и `width_factor` для переменной ширины штриха. Покрыт юнит-тестами и `tests/tablet.rs`.
- На панели появились `Quick actions` (размер шрифта 8–300 px + 24 команды: жирный, выравнивание, давление пера, авто-фигуры, привязка к сетке, сглаживание, выделение, порядок, буфер, зум, сброс вида, ориентация панели, смена фона, сохранение сессии, копирование рисунка) и кнопки `A−`/`A+` на горизонтальной панели; отключаются в `Appearance → Overlay toolbar`.

### 17.6. UI Draft Light и локализация

- Новый визуальный мир Draft Light (`DESIGN.md`): минеральный холст, фарфоровые листы, хвойная боковая панель и hero, лаймовые регистрационные метки, self-hosted шрифты Unbounded и Golos Text (SIL OFL 1.1, `ui/fonts/`). Все 11 страниц, мастер, Command Palette, модальные окна и тосты переведены на новую систему; светлая/тёмная/system/custom темы, WCAG-контраст акцента и reduced-motion.
- Каталог локалей вырос до **969 ключей** в каждом из 13 языков; добавлены переводы серверных сообщений Rust и шаблонов `BACKEND_PATTERNS`, проверка `scripts/audit-i18n.cjs` (паритет ключей/плейсхолдеров/HTML-тегов, отсутствие битых символов) выполняется в CI.

### 17.7. Тесты, бенчмарки и CI

- Добавлены golden-image тесты (`tests/golden.rs`, `tests/golden/*.png`), property/fuzz (`tests/property.rs`, 7 тестов), короткий и длинный soak (`tests/soak.rs`), fault-тесты хранилища, расширенные unit-тесты кэша/dirty/spatial/памяти/планшета; всего 498 проходящих Rust-тестов и 1 `ignored` (длинный soak).
- `benches/core_bench.rs` + `benchmarks/baseline.json` + `scripts/bench-check.cjs`: CI-гейт падает при регрессии медианы более 20 % по 10 метрикам (dirty-swizzle, cache-hit, long-stroke, JPEG и др.).
- `docs/HARDWARE_MATRIX.md` и `docs/RELEASE_CHECKLIST.md` фиксируют обязательные ручные проверки; `scripts/e2e-smoke.cjs`, `scripts/measure-handles.cjs`, `scripts/audit-ui.cjs` проверяют реальный WebView2, ресурсы и UI.

### 17.8. Известные ограничения 1.2.1

- На dirty-кадрах, где фон/объекты меняются в большом регионе, возможен полный проход swizzle (tiny-skia pixmap сохранён); слой объектов при изменении динамики пересобирается целиком.
- Параллельный рендер мониторов не включён (не проводилось профилирование на multi-monitor конфигурациях); история использует ленивые снимки без per-object COW.
- Полноценный шейпинг сложных письменностей (GSUB/GPOS) не подключён; для составных сценариев используется базовая RTL-раскладка и fallback-цепочка шрифтов.
- Ручные проверки из `HARDWARE_MATRIX.md` (физический планшет, мультимонитор, сон/пробуждение, Windows 10 VM, старое железо) остаются обязательными перед публичным релизом.


## 18. Изменения 1.2.2

### 18.1. Изображения как объекты

- **Модель.** `ObjectGeometry::Image(ImageData { rect, width, height, data })`: `data` — PNG/JPEG/BMP в стандартном base64, поэтому объект самодостаточен в `.luma`-сессиях, undo-снимках, буфере обмена и экспорте. `rect` задаёт положение/размер на холсте до поворота объекта.
- **Модуль `drawing/images.rs`.** `normalize_image_bytes` (декодирование PNG/JPEG/BMP → RGBA → компактный PNG → base64), `rgba_to_png_base64` (буфер обмена), `decode_bytes_rgba`, `validate_payload` (лимиты, base64, сигнатура PNG/JPEG/BMP), `cached_pixmap` — декодированные premultiplied pixmap в LRU-кэше по хэшу содержимого (48 МБ, 24 записи), `trim_image_cache` вызывается из `trim_path_caches`. Лимиты в `drawing/limits.rs`: сторона ≤ 4096 px, ≤ 16 Мп, ≤ 8 МБ base64 на объект, ≤ 24 МБ на холст.
- **Рендер.** `renderer::render_image` рисует кэшированный pixmap через `draw_pixmap` с билинейной выборкой, трансформацией `ctx.transform → rotate(pivot) → translate(rect) → scale(rect / natural)` и прозрачностью объекта; учитывается в динамическом оверлее перемещения/поворота.
- **Вставка.** `platform::windows::get_clipboard_image` читает PNG-формат, затем `CF_DIBV5`/`CF_DIB` (24/32-бит, BI_RGB и BI_BITFIELDS/ALPHABITFIELDS, bottom-up и top-down, маски каналов). Команды `insert_image_file` и `insert_clipboard_image` нормализуют данные и шлют `OverlayCommand::InsertImage`; runtime центрирует картинку по `zoom_center()` и ограничивает 70 % меньшей стороны активного вьюпорта (без апскейла). `Engine::insert_image` проверяет лимиты, пишет один шаг Undo и выделяет объект.
- **Сессии и история.** `validate_canvas`/`sanitize_canvas` проверяют картинки и суммарный бюджет; `estimate_scene_bytes` учитывает payload. `SessionSnapshot`/копирование работают без изменений за счёт `Clone` модели.

### 18.2. История с переходом к шагу

- `Engine::history_jump(target)` завершает текст/жест, выполняет нужное число `undo_scene`/`redo_scene` (цель зажимается в `0..undo+redo`), очищает выделение и отдаёт один `DocumentChanged`.
- `OverlayRuntimeState` дополнен `undo_depth`/`redo_depth`; `OverlayCommand::HistoryJump`, Tauri-команда `history_jump`. UI: модалка `Overview → History…` со списком «Initial state / Step N» и текущей позицией.

### 18.3. Экспорт: водяной знак и копирование скриншотов

- `ExportSettings`: `watermark_enabled`, `watermark_text` (до 120 символов, токены `{date}`/`{time}`/`{datetime}`), `screenshot_copy_to_clipboard`. `RenderPlan.watermark` заполняется в `plan_export`; `render_plan` рисует плашку в правом нижнем углу выходного растра (`draw_export_watermark`, размер шрифта масштабируется от размера экспорта, попадает в предпросмотр).
- `OverlayEvent::ScreenshotCaptured` в фоновом потоке дополнительно кодирует PNG и кладёт снимок в буфер (CF_DIBV5 + PNG) при включённой настройке.

### 18.4. Пресеты инструментов и горячие клавиши

- `ToolPreset { name, tool, color, size, opacity, smoothing }` в `DrawingSettings.tool_presets` (≤ 9; по умолчанию Red pen, Highlighter, Eraser; санитизация имён/цвета/диапазонов).
- `Engine::apply_tool_preset` применяет всё атомарно (смена инструмента через `on_tool_changed`, цвет, размер, непрозрачность, сглаживание) и отдаёт одно `ParamsChanged`. `OverlayCommand::ApplyPreset(index)` берёт пресет из `self.settings`.
- Каталог хоткеев расширен вариантами `Preset1…Preset9` (serde-id `preset_1…preset_9`, группа `Presets`, `Ctrl+1…Ctrl+9`, ActiveOnly). UI-пресеты хранятся в настройках; `migrateLegacyPresets()` один раз переносит старые записи из localStorage.

### 18.5. Порядок, UI и проверки

- `SelectionAction::BringForward/SendBackward` — пошаговое перемещение по z-порядку (bubble-проход, сохраняющий относительный порядок мультивыделения).
- UI: кнопки «Image from file…» / «Paste image» / «History…» / «Bring forward» / «Send backward» в Overview, поля водяного знака и «Screenshot to clipboard» в Export, окно «Что нового в {version}» после обновления (повторно — `Advanced → What's new`), 92 команды палитры, 968 ключей × 13 языков.
- Тесты: `drawing::images` (roundtrip, лимиты, нормализация JPEG, кэш), `export` (водяной знак, BMP, pHYs, шаблоны, даты), `session` (валидация/санитизация картинок), `flows` (вставка/рендер/Undo картинок, history_jump, пресеты, Bring forward/Send backward), `settings` (пресеты, водяной знак). Итого 509 проходящих Rust-тестов + 52 Node UI-теста.


## 19. Изменения 1.2.3

### 19.1. Универсальный Freeform

- **Режимы рисования.** `FreeformG` хранит `pressed`/`press_pos`/`fresh`/`dragging`/`dragged`/`drag_base`/`smoother`/`smoothing`/`min_sample_dist`. Короткое нажатие добавляет угол; движение дальше порога `FREEFORM_DRAG_THRESHOLD_PX = 5` px переводит жест в drag-скетч: `StrokeSmoother` сглаживает сэмплы (≤ `FREEFORM_MAX_DRAG_SAMPLES = 2048`), превью строится `freeform_preview_object`, а при отпускании контур упрощается итеративным RDP (`simplify_freeform_outline`, ≤ 96 углов) и коммитится. Клик по первой точке в радиусе `FREEFORM_CLOSE_SNAP_PX = 11` px или двойной клик замыкает фигуру; правая кнопка отменяет черновик.
- **Сохранение черновика.** `finish_gesture_gracefully` для `Gesture::Freeform` вызывает `flush_freeform_drag` + `commit_freeform`; `on_tool_changed` больше не отменяет freeform. `commit_freeform` фиксирует стиль (цвет/толщину/прозрачность/заливку), проверяет лимиты объектов/точек и пишет `DocumentChanged`.
- **Клавиатурные команды движка.** `Engine::key_command`: Enter завершает, Esc отменяет (очищает превью), Backspace удаляет последний угол.

### 19.2. Редактирование углов

- **Гест `Gesture::Vertex`.** При перетаскивании угла (`freeform_vertex_index_at`, радиус `FREEFORM_VERTEX_HIT_PX = 9` px) поворот объекта запекается в вершины (`bake_freeform_rotation`), чтобы локальные координаты совпадали с мировыми; `move_freeform_vertex` обновляет одну вершину, объект исключается из кэша слоя через `begin_transform_layer` и рендерится динамическим оверлеем, история пишется лениво при первом изменении.
- **Добавление/удаление.** Двойной клик по ребру (`insert_freeform_vertex_on_edge`, проекция на ближайший сегмент, не ближе `min_vertex_dist` к существующим углам, лимит `MAX_FREEFORM_POINTS`) добавляет угол; Alt+клик по углу (`delete_freeform_vertex`, минимум 3 угла) удаляет. Оба действия — один шаг Undo.
- **Визуализация.** `SelectionVisual::vertices: Vec<VertexVisual { position, active }>` рисует круглые маркеры в пиксельном пространстве поверх маркеров рамки; для freeform `resize_handle_points` скрывает угловые маркеры рамки. Dirty-rect выделения учитывает вершины; активная вершина подсвечивается при наведении/перетаскивании. В процессе рисования `build_selection_visual` показывает углы черновика и подсвечивает первую точку при замыкании.
- **Тесты.** `tests/flows.rs`: drag-скетч и упрощение, сохранение черновика при смене инструмента, замыкание по первой точке и управление клавишами, перемещение/добавление/удаление углов, редактирование углов повёрнутой фигуры с сохранением остальных углов. Всего 515 Rust-тестов; локализация — 969 ключей × 13 языков.

### 19.3. Исправление анимации лазерной указки

- **Причина бага:** `OverlayRuntime::on_frame_timer` перерисовывал сцену только при `scene_dirty`/`panel_dirty`, но для лазерной анимации эти флаги не выставлялись. Таймер перезапускался, кадры не рендерились, и след «замерзал» на экране до следующего ввода.
- **Исправление:** при `animation_redraw_needed(has_animation, laser_point_count)` (см. `overlay/runtime.rs`) таймер помечает поверхность активного холста (`Desktop` или видимая `Panel`) грязной и перерисовывает её. Условие учитывает `laser_point_count > 0`, чтобы после истечения последнего луча (`has_animation == false`) всё равно выполнить финальный кадр и стереть след. При смене инструмента на не-Laser `Engine::on_tool_changed` мгновенно очищает `laser`.
- **Тесты:** `flows::laser_trail_fades_smoothly_and_clears_on_tool_switch` (плавное уменьшение яркости между кадрами, полная очистка после истечения, очистка при смене инструмента) и `overlay::runtime::tests::animation_redraw_covers_laser_fade_and_cleanup_frame`.
