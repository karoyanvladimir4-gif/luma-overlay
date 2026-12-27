# Тестирование Luma Overlay 1.2.1

Документ описывает автоматические проверки, бенчмарки, CI-гейты и ручные проверки версии **1.2.1**. Исторические изменения и ограничения прошлых версий — в [CHANGELOG.md](CHANGELOG.md); матрица оборудования и обязательные ручные проверки перед релизом — в [HARDWARE_MATRIX.md](HARDWARE_MATRIX.md) и [RELEASE_CHECKLIST.md](RELEASE_CHECKLIST.md).

## 1. Автоматические проверки

### 1.1. Сводка

| Команда | Результат |
|---|---|
| `cargo fmt --manifest-path src-tauri/Cargo.toml --check` | PASS |
| `cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets --locked -- -D warnings` | PASS, 0 предупреждений |
| `cargo test --manifest-path src-tauri/Cargo.toml --all-targets --locked` | PASS: **455 passed, 0 failed, 1 ignored** (длинный soak) |
| `cargo test -p luma-setup-tools --locked` | PASS: 24 теста |
| `cargo test -p luma-setup-tools --features test-hooks --locked` | PASS: 24 теста |
| `node --check ui/app.js` | PASS |
| `node --test "ui/tests/*.test.cjs"` | PASS: 52 теста |
| `node scripts/audit-i18n.cjs` | PASS: 885 ключей × 13 локалей, 0 пропусков/битых строк |
| `cargo deny --manifest-path src-tauri/Cargo.toml check` | PASS (лицензии, запреты, источники, advisories) |
| `cargo deny --manifest-path setup-tools/Cargo.toml check` | PASS |
| `cargo audit --file Cargo.lock` | выполняется в CI как информационный шаг |
| `node scripts/generate-third-party-notices.cjs` | PASS; полные тексты лицензий и шрифтов OFL в `THIRD_PARTY_NOTICES.md` |

### 1.2. Rust-тесты приложения (`luma-overlay`)

- **381 модульных тестов** (`src-tauri/src/**`): рендер и слоистый `SceneCache`, dirty-rect, SIMD swizzle/fill (AVX2/SSE2/scalar equivalence), пространственный индекс, LRU-кэши, `perf`, `memory` (trim при давлении и простое), `tablet` (декодирование давления/наклона/флагов пера, palm rejection), геометрия, объекты, история с бюджетом памяти, smooth-штрих, текст/раскладка, иконки, экспорт, хоткеи (chord/state/manager/actions, адаптивный watchdog), настройки (миграция v1→v2, `sanitize`), атомарное хранилище и бэкапы, сессии `.luma`, CLI, self-check, i18n, конфигурация окон.
- **`tests/flows.rs`** — 46 интеграционных сценариев движка и контроллера: рисование, фигуры, текст, стикеры, маркеры, spotlight, undo/redo, сессии и восстановление, DSL, экспорт, память истории, быстрые действия.
- **`tests/backdrop.rs`** — 6 тестов фона: прозрачность 0–100 %, Paper `#FFFFFF`, все режимы, сохранение фона при кэше, сброс кэша при смене настроек, политика режимов мыши.
- **`tests/tablet.rs`** — 9 тестов планшета: давление в каждой точке штриха, наклон, перевёрнутый ластик, боковая кнопка, palm rejection, связность Windows Ink-констант в runtime, сохранение настроек.
- **`tests/property.rs`** — 7 property/fuzz-тестов (геометрия, сериализация `.luma`, валидация, DSL, цвета, кодирование/декодирование).
- **`tests/golden.rs`** — 1 golden-image тест (`tests/golden/tools_light.png`, `zoom_rotate.png`): повторная растеризация в пределах допуска; переблагословение — только осознанно (`BLESS_GOLDEN=1`).
- **`tests/soak.rs`** — короткий soak (1 тест) выполняется в CI; длинный soak (`--ignored`) — перед релизом.
- **`tests/contracts.rs`** — 4 контрактных теста: CSP/ACL/IPC-разрешения и окно `tauri.conf.json`, наличие supply-chain/скриптов/инструментов, полнота 13 локалей, соответствие README.md/README.ru.md и TESTING текущим числам (74 commands / 74 команд, `settings.corrupt-`, отсутствие устаревших формулировок).

### 1.3. setup-tools

- 24 модульных теста по умолчанию и 24 с фичами `test-hooks` (пакет `.lpk`, подписи Ed25519, манифест и срок действия `not_after_unix_ms`, хеши, пути, атомарная запись, sandbox-перенаправления, UTF-8-обрезка, проверка подписи).
- `node scripts/test-setup-tools.cjs` — реальные сценарии в изолированной песочнице: установка, обновление, откат, локальный и HTTP-источник, проверка SHA-256/подписи, удаление с бэкапом, самоперезапуск, защита чужих файлов/реестра, legacy-установка.
- `scripts/test-setup-gui.ps1` — GUI-сценарии реальных окон INSTALL/UPDATE/UNINSTALL (Enter, клик по флажку, WM_CLOSE, состояния отмены).

### 1.4. UI и локализация

- `ui/tests/*.test.cjs` — 52 Node-теста: контракты разметки/доступности, темы и контраст, i18n-бэкенд (перевод составных сообщений Rust и шаблонов), поведение UI-функций, устойчивость к данным.
- `scripts/audit-i18n.cjs` — паритет 885 ключей во всех 13 локалях, плейсхолдеры, HTML-теги, краевые пробелы, битые символы (`U+FFFD`), отсутствие непереведённых литералов и атрибутов в `index.html`.
- `scripts/audit-ui.cjs` — запуск реального portable-exe с изолированным профилем WebView2, обход всех 11 страниц (горизонтальный overflow, объём контента), проверка языков (ru/hy и все 13), записи хоткеев, self-check, экспорта, сессий, палитры, узкого окна 480 px, утечек английских строк и ошибок консоли/CSP. Последний прогон: **0 находок**; скриншоты и `audit-evidence.json` пишутся в `reports/audit-ui/` (каталог в `.gitignore`).

### 1.5. E2E и ресурсы

- `node scripts/e2e-smoke.cjs <exe>` — реальный WebView2: 11 страниц, Command Palette, мастер, экспорт, сессии, хоткеи, i18n, CSP-консоль, soak-активация.
- `node scripts/measure-handles.cjs <exe>` — контроль GDI/USER-хэндлов и потоков при переключении UI; закрытие в трей освобождает дочерние процессы WebView2.
- `node scripts/measure-memory.cjs <exe> [open|tray]` — рабочий набор нативного процесса и WebView2.
- `node scripts/check-backdrop.cjs`, `node scripts/check-tablet.cjs`, `node scripts/test-overlay-hotkeys.cjs` — тематические проверки фона, планшета и реальных OS-хоткеев.

## 2. Бенчмарки и CI-гейт

`cargo bench --manifest-path src-tauri/Cargo.toml --bench core_bench --locked` печатает JSON (при `BENCH_JSON=1`) или таблицу. `node scripts/bench-check.cjs <log> --baseline benchmarks/baseline.json --tolerance 0.20` сравнивает 10 метрик с baseline и падает при регрессии медианы более чем на 20 %. Обновление baseline (`--update`) — только при осознанном улучшении.

| Метрика (референсный ПК, release) | Значение |
|---|---|---|
| Dirty swizzle 1080p | ≈ 16.7 µs (полный кадр ≈ 810.9 µs, ускорение ≈ 48×) |
| `engine.cache_hit` (240 объектов + preview) | ≈ 112.8 µs (полная сцена ≈ 11.45 ms) |
| Экспорт PNG | ≈ 34 ms |
| Экспорт JPEG | ≈ 82 ms |

## 3. CI

`.github/workflows/ci.yml` (push/PR/manual) выполняет два job'а:

1. **setup-tools:** fmt, clippy (default и `test-hooks`, `-D warnings`), тесты обоих наборов, `cargo deny`.
2. **windows:** fmt/clippy/check, полный `cargo test --all-targets --locked`, компиляция бенчмарков и гейт 20 %, soak, JS-тесты, i18n-аудит, `cargo deny`/`cargo audit`, генерацию notices, сборку Tauri (portable + NSIS), сборку setup-tools, E2E/GUI-сценарии, E2E smoke, портативный `--version`/`--selfcheck`, SBOM, `SHA256SUMS.txt` и загрузку артефактов.

`.github/workflows/release.yml` (тег `v1.2.1` или ручной запуск на теге) дополнительно требует секреты подписи, подписывает код Authenticode, собирает цепочку `UNINSTALL → payload → UPDATE → INSTALL`, подписывает `latest.json`, `SHA256SUMS.txt` и SBOM (Ed25519) и публикует GitHub Release.

## 4. Ручные проверки и честные ограничения

Перед публичным релизом обязательно выполняются пункты из [HARDWARE_MATRIX.md](HARDWARE_MATRIX.md) и [RELEASE_CHECKLIST.md](RELEASE_CHECKLIST.md). В частности, на реальном оборудовании проверяются: Windows 10 VM, CPU без AVX2, 4 ГБ RAM, HDD, интегрированная графика, 60/120/144/240 Гц, мультимонитор со смешанным DPI и отрицательными координатами, горячее подключение мониторов, RDP, сон/пробуждение, физический графический планшет (давление, наклон, ластик, palm rejection), Above-app слежение за окном, установка/обновление/откат/удаление поверх предыдущей версии и не-ASCII пути профиля.

Не покрыто автоматикой и остаётся ручным: физический ввод с тачпада/планшета, защищённый контент Windows (UAC secure desktop, DRM, эксклюзивный fullscreen), ввод поверх окон от администратора (UIPI), реальные драйверы принтеров/видеокарт, поведение SmartScreen без сертификата подписи, а также стилистическая вычитка переводов 10 языков носителями.

Локальный прогон E2E не должен затрагивать рабочие настройки пользователя: используются `--portable`, временные каталоги и `LUMA_E2E_ALLOW_MULTI`/изолированный `WEBVIEW2_USER_DATA_FOLDER`. Если установленный `luma-overlay.exe` уже запущен, его останавливают на время E2E и запускают снова с `--autostart` после проверок.
