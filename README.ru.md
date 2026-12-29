# Luma Overlay 1.2.2

[**English**](README.md) · **Русский**

**Luma Overlay** — нативное Windows-приложение для рисования поверх любых окон. Нажмите и удерживайте (или переключите) глобальную горячую клавишу, рисуйте мышью, тачпадом или пером поверх любой программы и мгновенно уберите прозрачный слой, не прерывая работу. Рисунки можно сохранять в сессии `.luma`, экспортировать в PNG с прозрачностью или JPEG и настраивать через отдельное окно без ручной правки конфигов.

Вся логика отрисовки, ввода, горячих клавиш, окон, локализации, сессий и экспорта написана на **Rust**. Интерфейс настроек — лёгкая оболочка на Tauri 2 (WebView2), которая только отображает состояние и отправляет команды; в оверлее браузер не участвует.

> **Нумерация версий.** Актуальный выпуск — **1.2.2** (панель продуктивности: изображения, история, водяные знаки, пресеты и экспорт v2 поверх Draft Light из 1.2.1). Версия приложения, установщика, манифестов и документации — `1.2.2`.

![Luma Overlay — Overview (Draft Light)](docs/screenshots/overview-light.png)

## Что нового в 1.2.2

- **Изображения как объекты.** Вставка PNG/JPEG/BMP из файла или прямо из буфера обмена (`Overview → Image from file… / Paste image`, палитра команд). Картинка ведёт себя как обычный объект: перемещение, масштабирование за маркеры, поворот, порядок, копирование/вставка, Undo/Redo. Содержимое хранится в сессии `.luma` (base64 PNG), ограничено по размерам (до 4096 px, 16 Мп, 24 МБ на холст) и кэшируется в декодированном виде.
- **История с переходом к шагу.** `Overview → History…` показывает все шаги активного холста (undo + redo) и позволяет прыгнуть в любой одним вызовом; Undo/Redo продолжают работать.
- **Экспорт v2.** BMP без потерь, PNG-метаданные DPI (`pHYs`: Off/72/96/150/300/600), шаблоны имён файлов с токенами `{date}`, `{time}`, `{datetime}`, `{format}`, `{width}`, `{height}`, `{scale}`, подпапки по дате `YEAR/YEAR-MM-DD`, водяной знак с токенами в правом нижнем углу, копирование области экрана и скриншотов в буфер обмена.
- **Пресеты инструментов 1–9.** Пресеты хранятся в настройках, применяются кликом или глобальными `Ctrl+1 … Ctrl+9` (активны при показанном оверлее); старые локальные пресеты автоматически переносятся.
- **Выравнивание, распределение и порядок.** 6 режимов выравнивания, распределение по горизонтали/вертикали, пошаговые «Bring forward / Send backward».
- **Профили настроек, сброс страниц, шпаргалка.** Экспорт/импорт JSON-профиля настроек, сброс отдельной страницы, печатная шпаргалка по горячим клавишам.
- **Окно «Что нового»** после обновления версии (повторно — `Advanced → What's new`).
- **Производительность.** LUT-преобразование premultiplied→straight RGBA в экспорте PNG и буфере обмена (12.1 мс → 2.2 мс на 1080p), ускоренная конвертация BGRA для скриншотов, новый бенчмарк `export.unpremultiply 1080p`.
- **Локализация и UI.** 13 языков, **968 ключей** в каждом, палитра команд — **92** команды; сохранены Draft Light, слоистый `SceneCache`, dirty-rect презентация и профили производительности из 1.2.1.

Архив изменений 1.2.1, 1.2.0 и 1.0.x — в [docs/CHANGELOG.md](docs/CHANGELOG.md).

## Скриншоты

| Overview — светлая тема | Overview — тёмная тема |
|---|---|
| ![Overview light](docs/screenshots/overview-light.png) | ![Overview dark](docs/screenshots/overview-dark.png) |

| Drawing | Export |
|---|---|
| ![Drawing](docs/screenshots/drawing-light.png) | ![Export](docs/screenshots/export-light.png) |

| Интерфейс на армянском (`hy`) | Hotkeys |
|---|---|
| ![Armenian overview](docs/screenshots/overview-hy.png) | ![Hotkeys](docs/screenshots/hotkeys-light.png) |

## Возможности

### Рисование и оверлей

- **Hold Mode** (удерживайте клавишу — слой виден; отпустили — скрыт; потеря key-up исправляется watchdog) и **Toggle Mode** (переключение по нажатию, фильтрация автоповтора и повторных нажатий, отдельная клавиша выключения).
- **Caps Lock как шорткат:** `Intercept` (состояние Caps Lock в Windows не меняется) или `Pass through`.
- **Отображение:** Fullscreen (все мониторы / основной / выбранный), **Above app** (слежение за окном-целью, деактивация при сворачивании/закрытии), **Floating panel** (перемещение, resize, прозрачность, закрепление, собственный холст).
- **Фон:** Transparent / Dim / Paper / Custom (любой цвет и пресеты), точная прозрачность 0–100 %.
- **Пять режимов мыши:** Draw, Selective (клики по пустым местам проходят в приложение под слоем), Click-through, Interactive, Locked; панель инструментов всегда кликабельна.
- **Режимы производительности:** «Энергосбережение» (потолок 30 fps, облегчённые эффекты и след лазера, урезанные кэши, быстрое освобождение памяти), «Сбалансированный» (целевой FPS и адаптивное качество) и «Максимальная производительность» (частота дисплея до 300 fps, полные эффекты, более плотный след лазера). Переключение и сохранение — без перезапуска.
- **Инструменты:** Pen, Pencil, Brush (скорость влияет на толщину), Highlighter, Marker, Eraser; фигуры Line, Arrow, Double arrow, Rectangle, Rounded rectangle, Circle, Ellipse, Triangle, Polygon (3–12 сторон), Freeform; Text (шрифт/размер/жирный/выравнивание, многострочный); Sticky notes; Numbered markers; Laser pointer; Spotlight; Ruler & measure; Colour picker (GDI); Screenshot region.
- **Редактирование:** Select/Move/Resize/Rotate, рамка выделения, Copy/Paste (в т.ч. между холстами), Duplicate, Delete, Select all, Clear all, Undo/Redo с бюджетом памяти; зум 50–400 % (Ctrl+колесо, средняя кнопка — панорама); сглаживание ввода и tap guard для тачпада. **Выравнивание и распределение** двух и более выбранных объектов (по левому краю/центру/правому, верху/середине/низу; по горизонтали/вертикали) одним шагом Undo.
- **Быстрые действия на панели:** flyout с ползунком размера шрифта (8–300 px) и 24 командами одним кликом (жирный, выравнивание, давление пера, авто-фигуры, привязка к сетке, сглаживание, выделить всё, дублировать, удалить, порядок, копировать/вставить, зум, сброс вида, ориентация панели, смена фона, сохранить сессию, копировать рисунок в буфер); горизонтальные кнопки `A−`/`A+`. Отключается в `Appearance → Overlay toolbar`.
- **Экспорт:** PNG (прозрачный/на подложке, с необязательными метаданными печати 72/96/150/300/600 DPI), JPEG (качество 40–100) и BMP без потерь, область «все дисплеи / выбранная область / содержимое панели», масштаб 0.25×–4×, живой предпросмотр, атомарная запись, «Reveal in Explorer», быстрый экспорт `Ctrl+E`. Имя файла задаётся шаблоном (`{date}`, `{time}`, `{datetime}`, `{format}`, `{width}`, `{height}`, `{scale}`), опционально — подпапки по дате `YEAR/YEAR-MM-DD`.
- **Копирование области в буфер:** выберите прямоугольник на экране — его пиксели (без слоя аннотаций) сразу попадут в буфер обмена Windows.
- **Профиль настроек и сброс страницы:** экспорт всех настроек в переносимый JSON-профиль, импорт на другом ПК и сброс отдельной страницы настроек к значениям по умолчанию, не затрагивая остальные.
- **Графические планшеты (Windows Ink / `WM_POINTER`):** давление и наклон для каждой точки штриха, перевёрнутый стилус/ластик, боковая кнопка как панорама, palm rejection; переключатели — в `Drawing → Stroke feel`.
- **Smart Shape Recognition & Auto-Correction (как в Apple Notes):** нарисуйте фигуру от руки мышью, пером или пальцем и задержите указатель в последней точке примерно на 600 мс (окно 500–700 мс, настраивается). Все 112 фигур также доступны как готовые в галерее **Вставить фигуру**. Штрих плавно превращается в ровную фигуру из **каталога на 112 фигур** (линии, стрелки, многоугольники 3–12 сторон, звёзды 4/5/6/8, сердце, полумесяц, капля, облако, спираль, кольцо, скобки, молния, фигуры Рёло, лемниската, кардиоида, суперэллипс, арбелос, пентаграмма/гексаграмма, проекции куба/цилиндра/конуса/пирамиды/тора, синусоидальный сегмент, фигура Лиссажу) с сохранением положения, размера и направления. Две базы фигур на выбор (`shape_bases/base_user_geometry.json` и `shape_bases/base_pro_invariant.json`), три режима мощности (`light` / `medium` / `ultra`) и три алгоритма (`geometric` / `vector_invariant` / `multi_candidate`) переключаются в рантайме в **Drawing → Stroke feel**. Конвейер использует фильтр Савицкого–Голея, ресемплинг с защитой углов, RDP-аппроксимацию, инвариантное к повороту/масштабу комплексное выравнивание Прюкруста, дескрипторы Фурье/радиальные/поворотные, штрафы за путаницу и историю штрихов; компактный popover разрешает неоднозначные кандидаты, эвристика защищает рукописный текст от ложного распознавания, а один Undo возвращает исходный контур. Быстрый отпуск сохраняет свободный штрих; продолжение движения после паузы продолжает рисование от руки; всё работает при любом масштабе, на обоих холстах и с обычной историей Undo/Redo.

### Настройки, локализация и диагностика

- **11 страниц настроек:** Overview, General, Language, Overlay, Drawing, Mouse & Touchpad, Hotkeys, Appearance, Performance, Export, Advanced.
- **Command Palette (`Ctrl+K`):** 92 команд — переходы по разделам, действия, инструменты, выравнивание, режимы мыши, языки; нечёткий поиск, история, управление `↑`/`↓`/`Enter`/`Esc`.
- **Печатная шпаргалка по горячим клавишам:** все назначенные сочетания, сгруппированные по действиям, с готовым макетом для печати.
- **Мастер первого запуска** (4 шага, пропускаемый): язык → режим активации и запись клавиши → автозапуск → шпаргалка и кнопка «Начать рисование». Повторно открывается через `General → Setup wizard` или `--wizard`.
- **Локализация на 13 языков:** English (`en`), Հայերեն (`hy`), Русский (`ru`), Deutsch (`de`), Français (`fr`), Español (`es`), Italiano (`it`), Português (`pt`), Polski (`pl`), Türkçe (`tr`), 简体中文 (`zh-CN`), 日本語 (`ja`), 한국어 (`ko`). **968 ключей** в каждом языке; переключение без перезапуска, меню трея пересобирается, системный язык определяется через `GetUserDefaultUILanguage`. Подробности — [docs/LOCALIZATION.md](docs/LOCALIZATION.md).
- **Сессии `.luma`:** сохранение/загрузка/удаление обоих холстов (desktop + panel), аварийное автосохранение и баннер **Session recovery** после сбоя.
- **Text-to-Shape DSL:** `rect`, `circle`, `ellipse`, `line`, `arrow`, `triangle`, `polygon`, `roundrect` с цветом/толщиной/заливкой; ошибки с номером строки; вся партия — один шаг Undo.
- **Цвета:** до 20 недавних цветов, копирование HEX / RGB / HSL.
- **Самопроверка и диагностика:** 7 проверок (`--selfcheck` или `Advanced → Run self-check`), версия WebView2, DPI-осведомлённость, автозапуск, логи, отчёт диагностики, живые метрики FPS/кадра/задержки ввода.
- **Трей, автозапуск HKCU, единственный экземпляр, закрытие в трей** с освобождением процессов WebView2.

## Установка и первый запуск

### Готовые сборки (GitHub Releases)

Релизные артефакты собираются workflow [`.github/workflows/release.yml`](.github/workflows/release.yml) и прикладываются к GitHub Release (каталог `dist/` — сборочный выход и в репозиторий не коммитится):

| Артефакт | Назначение |
|---|---|
| `Luma-Overlay-1.2.2.exe` | Портативный/обычный exe приложения (`--portable` хранит данные рядом с exe). |
| `Luma-Overlay-1.2.2-Setup-x64.exe` | Установщик NSIS (13 языков, выбор языка). |
| `INSTALL.exe` | Нативный установщик: проверка системы, установка в `%LOCALAPPDATA%\Luma Overlay`, ярлыки, автозапуск, запись в «Приложения и возможности». |
| `UPDATE.exe` | Обновление с проверкой подписи/SHA-256, резервной копией и откатом. |
| `UNINSTALL.exe` | Полное удаление с опциональным бэкапом данных и самоперезапуском из временной папки. |
| `Luma-Overlay-1.2.2.lpk`, `latest.json` | Офлайн-пакет и подписанный манифест обновления (Ed25519). |
| `SHA256SUMS.txt`, `sbom.cdx.json`, `LICENSE`, `THIRD_PARTY_NOTICES.md` | Контрольные суммы, SBOM, лицензии. |

Релизная сборка **fail-closed**: для неё обязательны секреты репозитория `WINDOWS_CERTIFICATE_BASE64`, `WINDOWS_CERTIFICATE_PASSWORD`, `LUMA_UPDATE_PUBLIC_KEY_HEX`, `LUMA_UPDATE_SIGNING_KEY` (подпись Authenticode + подпись манифеста). Без них workflow завершится ошибкой — неподписанные сборки не публикуются. Чек-лист — [docs/RELEASE_CHECKLIST.md](docs/RELEASE_CHECKLIST.md).

1. Запустите `Luma-Overlay-1.2.2-Setup-x64.exe` или `INSTALL.exe` и следуйте шагам (права администратора не нужны).
2. При первом запуске откроется **мастер настройки**: язык, режим Hold/Toggle и клавиша, автозапуск.
3. Обновление — `UPDATE.exe` (ярлык «Update Luma Overlay»); журналы — в `<установка>\logs\install.log` и `update.log`.
4. Удаление — «Параметры → Приложения», ярлык «Uninstall Luma Overlay» или `UNINSTALL.exe --silent`.

Тихий режим и автоматизация (результат — JSON в stdout и в файл `--result`; коды выхода: 0 — успех, 1 — ошибка операции, 2 — ошибка аргументов):

```
INSTALL.exe   --silent [--dir <папка>] [--no-autostart] [--no-desktop] [--no-launch] [--result out.json]
UPDATE.exe    --silent [--check] [--source embedded|<файл.lpk|файл.json>|http(s)://…] [--launch] [--result out.json]
UNINSTALL.exe --silent [--no-backup] [--dir <папка>] [--result out.json]
```

Для изолированной проверки без затрагивания реальной установки все три программы поддерживают `--sandbox <папка>` и `--verbose` (в dev/test-hooks сборках).

### Командная строка приложения

```
luma-overlay.exe [options]
  --autostart     Тихий старт в области уведомлений (запись автозапуска)
  --minimized     Старт свёрнутым в трей
  --no-ui         Старт без главного окна (только трей и хоткеи)
  --selfcheck     Выполнить самопроверку, записать отчёт и выйти (0/1/2/3)
  --portable      Хранить настройки, логи и сессии рядом с exe
  --wizard        Показать мастер первого запуска снова
  --version       Показать версию
  --help          Показать справку
```

## Горячие клавиши по умолчанию

Все комбинации переназначаются в разделе **Hotkeys**. «Global» действия работают всегда; остальные — только пока оверлей активен; во время ввода текста активные шорткаты приостанавливаются.

| Действие | Клавиши | Область |
|---|---|---|
| Hold to draw / Toggle drawing | `F1` | Global |
| Toggle click-through | `F3` | активный оверлей |
| Cycle mouse mode (Draw → Selective → Click-through → Interactive → Locked) | `F4` | активный оверлей |
| Undo / Redo | `Ctrl+Z` / `Ctrl+Y` | активный оверлей |
| Select all / Copy / Paste / Duplicate / Delete | `Ctrl+A` / `Ctrl+C` / `Ctrl+V` / `Ctrl+D` / `Delete` | активный оверлей |
| Quick export / Copy drawing to clipboard | `Ctrl+E` / `Ctrl+Shift+C` | активный оверлей |
| Save session | `Ctrl+S` | Global |
| Zoom in / Zoom out / Thicker / Thinner | `Ctrl+=` / `Ctrl+-` / `Ctrl+Shift+=` / `Ctrl+Shift+-` | активный оверлей |
| Инструменты: Select, Pen, Brush, Highlighter, Eraser, Line, Arrow, Rectangle, Ellipse, Text, Sticky note | `V`, `P`, `B`, `H`, `E`, `L`, `A`, `R`, `O`, `T`, `N` | активный оверлей |
| Command Palette | `Ctrl+K` | окно настроек (не в мастере) |
| Скрыть оверлей / выйти из Locked | `Esc` | активный оверлей или выбор области |
| Закрыть мастер / палитру / диалог | `Esc` | окно настроек |

`F1` одновременно назначен на Hold и Toggle намеренно: в каждом режиме активна только одна привязка. Во время ввода текста первое нажатие `Esc` завершает редактирование, второе — скрывает оверлей; при выборе области экспорта `Esc` отменяет выбор.

## Как пользоваться

- **Рисование и навигация:** рисуйте перетаскиванием; мелкие быстрые касания (< 3 px и < 220 мс) отбрасываются как случайные (tap guard отключается в `Mouse & Touchpad`). Колесо/два пальца — панорама и зум, `Ctrl + колесо` — зум к указателю, средняя кнопка — панорама. В режиме **Select** перетаскивайте объекты, меняйте размер за маркеры, вращайте круглым маркером; двойной клик по тексту или стикеру — редактирование.
- **Панель инструментов** перетаскивается за грип; ориентация, прозрачность, позиция и быстрые действия — в `Appearance`.
- **Сессии и восстановление:** `Overview → Canvas session → Save session / Sessions…`. Автосохранение обновляется через ~3.5 с после изменений; после аварийного завершения появляется баннер **Session recovery** (Restore / Discard). Формат `.luma` — JSON с `format_version: 1`.
- **Shapes from text (DSL):** `Overview → Quick tools → Shapes from text…`. Поддерживаются комментарии `# ...`, пустые строки, отрицательные и дробные координаты, команды без учёта регистра; при ошибке показывается строка и причина, холст не меняется.
- **Самопроверка:** `Advanced → Diagnostics` и `Advanced → Self-check`; пункт «Run self-check» есть в трее и в Command Palette.
- **Экспорт:** раздел **Export**; для выбранной области — «Choose on screen» (правый клик — отмена). Инструмент **Screenshot Region** сохраняет прямоугольник в PNG в папку экспорта.

## Где хранятся данные

| Что | Установленная версия | Портативная версия (`--portable` / `--features portable`) |
|---|---|---|
| Настройки | `%APPDATA%\Luma\Luma Overlay\config\settings.json` | `<папка exe>\settings.json` |
| Бэкап повреждённых настроек | `…\config\settings.corrupt-<timestamp>.json` | `<папка exe>\settings.corrupt-<timestamp>.json` |
| Сессии и автосохранение | `…\config\sessions\*.luma` | `<папка exe>\sessions\*.luma` |
| Логи (суточная ротация) | `%LOCALAPPDATA%\Luma\Luma Overlay\data\logs\luma.log.YYYY-MM-DD` | `<папка exe>\logs\luma.log.YYYY-MM-DD` |
| Отчёт самопроверки / диагностики | `…\data\logs\selfcheck-report.txt`, `diagnostics-report.txt` | `<папка exe>\logs\…` |
| Паника | `…\data\logs\panic.log` | `<папка exe>\logs\panic.log` |
| Экспорт по умолчанию | `%USERPROFILE%\Pictures\Luma Overlay` | то же |
| Автозагрузка (если включена) | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\LumaOverlay` | то же |

Приложение не делает сетевых запросов и не собирает телеметрию. Настройки пишутся атомарно (временный файл + `MoveFileExW` с `WRITE_THROUGH`), хранятся три ротационных бэкапа.

## Настройки по умолчанию

- **General:** автозагрузка выкл., закрытие в трей вкл., старт свёрнутым выкл., язык `system`, мастер первого запуска не пройден (для чистой установки).
- **Overlay:** Hold, Fullscreen (все дисплеи), фон Transparent (сила 32 %), режим мыши Draw, панель инструментов вкл., панель 960×600 при 94 % прозрачности, шапка панели вкл., не закреплена.
- **Drawing:** Pen, цвет `#FF3B30`, толщина 4 px, непрозрачность 95 %, сглаживание 45 %, наконечник Auto, кисть чувствительна к скорости, заливка выкл. (`#FFD60A`), радиус скругления 18 px, 5 сторон многоугольника, шрифт Segoe UI 28 px, выравнивание по левому краю, сетка выкл. (шаг 64 px), очистка при закрытии выкл., до 20 недавних цветов.
- **Mouse & Touchpad:** колесо — панорама и зум, `Ctrl + колесо` — зум, чувствительность 1.0×, средняя кнопка — панорама, tap guard вкл. (3 px / 220 мс), шаг точек 0.5 px, зум 50–400 %.
- **Hotkeys:** глобальные хоткеи вкл., Caps Lock — Intercept, привязки из таблицы выше.
- **Appearance:** тема System, акцент `#0A84FF`, радиус 14 px, масштаб интерфейса и иконок 100 %, прозрачность панели 100 %, анимации вкл. (100 %), ориентация Horizontal, позиция Auto.
- **Performance:** целевой FPS 60, история Undo 200 шагов, бюджет памяти истории 64 МБ на холст.
- **Export:** PNG, все дисплеи, масштаб 1×, прозрачный фон вкл., подложка `#FFFFFF`, качество JPEG 92, папка по умолчанию, «Reveal in Explorer» выкл.
- **Advanced:** лог-уровень Info, запись в файл вкл., watchdog 60 мс, отслеживание окна 33 мс.

## Миграция с 1.0.0

При первом запуске 1.0.1+ старый `settings.json` (`version: 1`) автоматически мигрирует в `version: 2`: значения сохраняются, новые поля получают значения по умолчанию, существующим пользователям выставляется `first_run_done = true`. Подробности, таблица полей, откат и FAQ — в [docs/MIGRATION.md](docs/MIGRATION.md).

## Ограничения и честные оговорки

- **Не реализовано (без заглушек):** лупа (Magnifier), слои, Drawing Presets 1–9, Session Recording/видео, Custom Brushes/Textures, Floating Panel Presets, Presentation Mode, Drawing Templates, Profiles, Auto-Update, Smart Snapping, жесты тачпада 3–4 пальцами, Export Pipeline v2 (WebP, DPI-теги, шаблоны имён, дата-подпапки), IME-композиция ввода текста.
- **Smart Shape Recognition** распознаёт фигуры из каталога на 112 фигур одиночным штрихом; рисунки в несколько штрихов, произвольные кривые, рукописный текст, подписи и галочки по замыслу остаются свободным рисованием (`multi_candidate` может помечать частичные совпадения, а эвристика плотности защищает текст/подписи). Агрессивное распознавание сильно искажённых набросков в режиме `ultra` является best-effort и может предложить 2–3 альтернативы в popover.
- **Подпись кода:** локально сертификат не используется; release-workflow требует секреты подписи и падает без них (fail-closed). Без подписи SmartScreen может предупреждать при запуске.
- **Частично оптимизировано:** на dirty-кадрах возможен полный проход swizzle RGBA→BGRA (tiny-skia pixmap сохранён); слой объектов пересобирается целиком при изменении динамики; параллельный рендер мониторов не включён без профилирования; история использует ленивые снимки без per-object COW.
- **Оборудование:** автоматические тесты покрывают несколько мониторов, смешанный DPI, планшет, сон/пробуждение и high-refresh логикой, но ручная проверка на физическом оборудовании (Windows 10 VM, CPU без AVX2, 4 ГБ RAM, HDD, интегрированная графика, 120–240 Гц, мультимонитор, планшет, RDP) остаётся обязательной перед публичным релизом — см. [docs/HARDWARE_MATRIX.md](docs/HARDWARE_MATRIX.md).
- **Ограничения Windows:** защищённый контент (экран входа, UAC secure desktop, DRM/protected content, эксклюзивный fullscreen) не перекрывается; поверх окон от администратора ввод от обычного процесса может не доставляться (UIPI).
- **Selective** опирается на альфа-канал слоя: фон Dim/Paper и сетка в нём отключаются; залитые непрозрачной заливкой объекты захватывают всю свою площадь.
- **Laser** и анимации не попадают в экспорт и живут только при активном оверлее.
- Рисунки без сохранения в сессию/экспорт не переживают закрытие приложения (аварийное автосохранение — последние изменения при наличии объектов).
- Локализация: переводы 10 языков (кроме `en`/`ru`/`hy`) выполнены автоматизированно с проверкой инвариантов; вычитка носителями остаётся рекомендуемой.

## Структура репозитория

```
.
├─ Cargo.toml                 корневой workspace (src-tauri и setup-tools)
├─ Cargo.lock
├─ src-tauri/                 приложение Luma Overlay (Rust + Tauri 2)
│  ├─ src/
│  │  ├─ app/                 state, commands, lifecycle, cli, selfcheck
│  │  ├─ config/              settings (миграция v1→v2), storage (атомарная запись, бэкапы)
│  │  ├─ diagnostics/         логирование, panic.log
│  │  ├─ drawing/             engine, objects, geometry, history, stroke, text, renderer, icons,
│  │  │                       cache (SceneCache/LRU), dirty (dirty-rect), spatial, color, dsl, limits
│  │  ├─ export/              PNG/JPEG, предпросмотр, скриншоты
│  │  ├─ hotkeys/             chord, actions, state, manager (LL-хук + адаптивный watchdog)
│  │  ├─ i18n/                каталог 13 локалей, LANGID → язык, fallback
│  │  ├─ input/, overlay/     pointer, window (DIB, ULW Indirect), monitor, interaction, toolbar, panel, runtime
│  │  ├─ platform/, session/  Win32-обёртки; модель и хранилище .luma
│  │  └─ lib.rs, main.rs, memory.rs, perf.rs, tablet.rs, concurrency.rs
│  ├─ tests/                  flows, contracts, property, golden (+ PNG), soak, backdrop, tablet
│  ├─ benches/core_bench.rs   воспроизводимые бенчмарки ядра
│  ├─ capabilities/, permissions/, icons/, nsis/, gen/
│  ├─ installer-hooks.nsh, tauri.conf.json
├─ setup-tools/               INSTALL.exe / UPDATE.exe / UNINSTALL.exe (Rust, Win32 GUI)
│  ├─ src/, src/bin/          install, update, uninstall, package (.lpk), crypto, gui, payload_builder
│  └─ payload/                payload.lpk + UPDATE.exe — compile-time кэш для include_bytes!,
│                             пересобирается scripts/build-distribution.ps1
├─ ui/                        окно настроек: HTML/CSS/JS без сборщика, шрифты Unbounded + Golos Text (OFL)
│  └─ tests/                  Node-тесты UI и i18n
├─ locales/                   13 JSON-локалей (968 ключей каждая)
├─ scripts/                   сборка, E2E/аудиты, i18n, SBOM, notices, бенчмарки, подпись
├─ benchmarks/baseline.json   baseline для CI-гейта регрессий (20 %)
├─ docs/                      ARCHITECTURE, TESTING, CHANGELOG, MIGRATION, LOCALIZATION,
│  │                          HARDWARE_MATRIX, RELEASE_CHECKLIST
│  └─ screenshots/            актуальные скриншоты UI (Draft Light)
├─ .github/workflows/         ci.yml, release.yml
├─ licenses/MPL-2.0.txt
├─ LICENSE (MIT), THIRD_PARTY_NOTICES.md, deny.toml, rust-toolchain.toml
├─ DESIGN.md, PRODUCT.md      дизайн-система и продуктовый контекст
└─ .gitignore                 target/, dist/, reports/, .opencode/, логи и временные файлы
```

Каталоги `dist/` и `reports/` — сборочные/тестовые выходы, они создаются скриптами и исключены из git.

## Сборка из исходников

Требования: Windows 10/11 x64, Rust **1.100.1** (закреплён в `rust-toolchain.toml`; `rust-version = 1.77`), MSVC Build Tools + Windows SDK, WebView2 Runtime, Node.js 24+ для JS-тестов/E2E и `@tauri-apps/cli@2.13.1`.

```powershell
# Формат, check, clippy, тесты, JS-тесты, cargo-deny, сборка Tauri и SHA256SUMS
powershell -ExecutionPolicy Bypass -File scripts\build.ps1

# Основные проверки по отдельности
cargo test --manifest-path src-tauri\Cargo.toml --all-targets --locked
cargo clippy --manifest-path src-tauri\Cargo.toml --all-targets --locked -- -D warnings
cargo bench --manifest-path src-tauri\Cargo.toml --bench core_bench --locked
cargo deny --manifest-path src-tauri\Cargo.toml check
node --check ui/app.js
node --test "ui/tests/*.test.cjs"
node scripts/audit-i18n.cjs

# Сборка приложения + NSIS-установщика (CLI закреплён)
npx --yes @tauri-apps/cli@2.13.1 build --ci

# Три программы установки/обновления/удаления в dist\ (статический CRT, x64)
powershell -ExecutionPolicy Bypass -File scripts\build-distribution.ps1
#   -Release -RequireSigning -SignThumbprint <SHA1> — продакшен-сборка (нужны ключи/сертификат)

# Проверка setup-tools (нужен собранный dist\)
cargo test -p luma-setup-tools --locked
cargo test -p luma-setup-tools --features test-hooks --locked
node scripts\test-setup-tools.cjs
powershell -File scripts\test-setup-gui.ps1
```

`ui/`, `locales/` и `THIRD_PARTY_NOTICES.md` встраиваются в бинарник на этапе компиляции (`build.rs`/Tauri). `dist/` создаётся скриптами `build.ps1`/`build-distribution.ps1`; `setup-tools/payload/payload.lpk` и `UPDATE.exe` лежат в git как compile-time вход для `include_bytes!` и каждый раз перегенерируются `build-distribution.ps1`.

## Тестирование

- **Rust (`luma-overlay`):** 509 тестов проходят, 1 длинный soak помечен `ignored` — модульные тесты (рендер/кэш/dirty-rect/spatial/память/perf/таблет/хоткеи/настройки/сессии/i18n, распознавание 112 фигур по матрице power × algo × base и др.), интеграционные `contracts` (4), `flows` (56), `backdrop` (6), `golden` (1), `property` (7), `short soak` (1), `tablet` (10).
- **setup-tools:** 24 теста по умолчанию + 24 с фичами `test-hooks`; E2E-сценарии в песочнице (`scripts/test-setup-tools.cjs`) и GUI-сценарии (`scripts/test-setup-gui.ps1`).
- **JS/UI:** 52 Node-теста (`node --test "ui/tests/*.test.cjs"`), синтаксис `ui/app.js`, i18n-аудит (968 ключей × 13 языков, плейсхолдеры, HTML-теги, серверные шаблоны) — PASS.
- **Бенчмарки:** `scripts/bench-check.cjs` сверяет 10 метрик с `benchmarks/baseline.json` и падает при регрессии > 20 %; на референсном ПК dirty swizzle 1080p ≈ 16.7 µs против 810.9 µs полного, cache-hit кадра с 240 объектами ≈ 112.8 µs против 11.45 ms полной сцены, экспорт PNG ≈ 34 ms / JPEG ≈ 82 ms.
- **E2E и ресурсы:** `scripts/e2e-smoke.cjs` (реальный WebView2: 11 страниц, палитра, мастер, экспорт, сессии, хоткеи, i18n, CSP, soak) — PASS; `scripts/measure-handles.cjs` — рост GDI/USER-хэндлов в пределах порога, закрытие в трей освобождает WebView2.
- **CI:** [`.github/workflows/ci.yml`](.github/workflows/ci.yml) запускает fmt, clippy, Rust-тесты, бенчмарки, soak, JS-тесты, i18n, cargo-deny/audit, сборку Tauri NSIS, setup-tools E2E/GUI, E2E smoke, портативный `--selfcheck`, SBOM и проверку артефактов.

Подробный журнал проверок, ограничения и ручной чек-лист — в [docs/TESTING.md](docs/TESTING.md), [docs/RELEASE_CHECKLIST.md](docs/RELEASE_CHECKLIST.md) и [docs/HARDWARE_MATRIX.md](docs/HARDWARE_MATRIX.md).

## Документация

[Архитектура](docs/ARCHITECTURE.md) · [Тестирование](docs/TESTING.md) · [Changelog](docs/CHANGELOG.md) · [Дорожная карта](ROADMAP.md) · [Миграция](docs/MIGRATION.md) · [Локализация](docs/LOCALIZATION.md) · [Матрица оборудования](docs/HARDWARE_MATRIX.md) · [Чек-лист релиза](docs/RELEASE_CHECKLIST.md) · [Дизайн](DESIGN.md) · [Продукт](PRODUCT.md) · [Сторонние компоненты](THIRD_PARTY_NOTICES.md)

## Лицензия

[MIT](LICENSE). Шрифты Unbounded и Golos Text распространяются по SIL Open Font License 1.1 (`ui/fonts/OFL-*.txt`); полные тексты лицензий сторонних компонентов — в [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) и [licenses/MPL-2.0.txt](licenses/MPL-2.0.txt).
