# Wooble Browser — Super Roadmap до готового MVP v0.1

> [!IMPORTANT]
> Миссия Wooble: сверхлёгкий нативный браузер на Rust + Servo 0.9.0 с нулевой фоновой нагрузкой на GPU, жёстким контролем ОЗУ через настоящую гибернацию вкладок и единым встроенным языком кастомизации Wooble Lang (.wbl) вместо тяжёлых JS-расширений.


## Целевые KPI для готового MVP v0.1 (против Google Chrome)

| Метрика | Цель Wooble MVP v0.1 | Типичный Chrome |
| --- | --- | --- |
| Холодный запуск окна (wooble://start) | < 250 мс | 800–1800 мс |
| Потребление ОЗУ на старте (оболочка + .wbl VM) | < 45 МБ RSS | 250–450 МБ |
| 30 открытых вкладок (2 активные + 28 в гибернации) | < 350–450 МБ RSS | 2.0–4.0 ГБ |
| Нагрузка на GPU в простое (статичная страница) | 0% GPU (0 загрузок текстур) | 1–5% GPU + GPU-процесс |
| Память под пользовательские правила и темы (.wbl) | < 10 КБ (байткод-VM без GC) | 50–300 МБ (JS-расширения) |
| Поиск по 50 000 записей истории/закладок (Ctrl+K) | < 1 мс (SQLite FTS5) | ~10–30 мс |

## Карта пути от текущего прототипа к MVP v0.1


### Phase 0 — Базовый фундамент (Выполнено)

Уже реализовано, интегрировано и покрыто 29 тестами (0 предупреждений):

- Окружение Windows под Servo 0.9.0: Rust 1.99.1 MSVC, VS Build Tools 2022, LLVM/clang 23.1.7 (libclang), CMake 4.4.4, Ninja.
- Контракты: wooble-types/lib.rs — единые типы тем, политик памяти, действий, ScriptEngine, RequestFilter.
- Встроенный язык кастомизации: wooble-lang/lib.rs — лексер, парсер, компилятор в байткод (65 байт для wooble.wbl), стековая VM с лимитом инструкций (1024), встроенный детектор трекеров, безопасный reload().
- Ядро браузера: wooble-core/lib.rs — вкладки, пространства (Main, Dev, Media), настоящая гибернация (уничтожение WebView), keep_alive, max_active_tabs, мониторинг RSS (sysinfo), Network Shield.
- Движок Servo 0.9.0: servo_backend.rs — однопроцессная сборка без GPU-процесса (SoftwareRenderingContext), живой перехват и блокировка HTTP/HTTPS-запросов через .wbl (load_web_resource), подтверждённый тест рендеринга HTML→RGBA за 0.60 с.
- Нативный UI: wooble-ui/lib.rs — eframe/egui 0.38, живые темы из .wbl, вертикальные/горизонтальные вкладки, Split View (Alt+S), Command Palette (Ctrl+K), Zen Mode (Ctrl+Shift+Z), живой редактор .wbl (Ctrl+E) и hot-reload с диска.

### Phase 1 — Полноценный веб-серфинг на Servo 0.9.0

Цель: превратить базовый вывод страниц в комфортный ежедневный браузер без раздражающих мелочей.

- **Открытие ссылок в новых вкладках (wooble-engine, wooble-core):**
  - [x] Реализовать `WebViewDelegate::request_create_new` (`target="_blank"` / `window.open()`) → автоматическое создание новой вкладки в Workspace исходной вкладки.
  - [x] Клик средней кнопкой мыши по ссылке / Ctrl+Click → фоновая вкладка.
- **Полноценная клавиатура, раскладки и буфер обмена (wooble-ui, wooble-engine):**
  - [x] Поддержка Ctrl+C, Ctrl+V, Ctrl+X, Ctrl+A внутри веб-полей + IME (кириллица, композиция символов).
  - [x] Горячие клавиши навигации: Ctrl+L (фокус адресной строки), F5 / Ctrl+R (обновить), Alt+Left/Alt+Right (назад/вперёд), Ctrl+=/Ctrl+-/Ctrl+0 (масштаб страницы через WebView::set_page_zoom).
- **Нативные контролы веб-страниц (EmbedderControl) (wooble-engine, wooble-ui):**
  - [x] Контекстное меню по ПКМ (ContextMenu: Назад, Вперёд, Копировать ссылку, Открыть в новой вкладке, Открыть в Split View).
  - [x] Простые диалоги (alert, confirm, prompt) в стильном модальном окне Wooble.
  - [x] Выпадающие списки `<select>` и диалог выбора файла (FilePicker).
- **Плавный ресайз и оптимизация рендера (wooble-engine, wooble-ui):**
  - [x] Debounce ресайза окна (65 мс), чтобы не пересоздавать буфер SoftwareRenderingContext на каждый промежуточный пиксель при перетаскивании границы окна.
  - [x] Пропускать read_to_image для скрытых/фоновых вкладок, которые не отображаются в Primary или Split View.
- **Базовый менеджер загрузок (wooble-engine, wooble-core, wooble-ui):**
  - [x] Перехват прямых ссылок на скачиваемые файлы (архивы, PDF, установщики) → сохранение в Downloads с компактным индикатором прогресса в топбаре.

### Phase 2 — Продакшн-хранилище (crates/wooble-storage на SQLite WAL + FTS5)

Цель: надёжное сохранение сессий, закладок, истории и настроек сайтов с лимитом кэша ≤ 2 МБ ОЗУ и нулевыми фризами UI.

- **Новый крейт crates/wooble-storage (rusqlite уже скомпилирован в воркспейсе):**
  - [x] Настройки SQLite WAL, synchronous = NORMAL, cache_size = -2000, auto_vacuum = INCREMENTAL и foreign_keys = ON.
  - [x] Версионированные миграции схемы через PRAGMA user_version.
  - [x] Фоновый поток записи с debounce 500 мс для сессий, сохранением последнего снимка и wal_checkpoint(TRUNCATE) при штатном закрытии.
- **Таблицы и функции:**
  - [x] workspaces + session_tabs: автосохранение и ленивое восстановление. Веб-представления создаются для видимых вкладок.
  - [x] bookmarks: папки и теги, звёздочка в адресной строке, импорт и экспорт JSON и Netscape HTML.
  - [x] history + FTS5: асинхронные подсказки в адресной строке и Ctrl+K с ранжированием по частоте и давности визита.
  - [x] site_prefs: сохранение настроек домена (JavaScript, масштаб, keep_alive) между перезапусками.
  - [x] Замер SQL на выборке из 50 000 записей в [отчёте](docs/BENCHMARKS.md).

### Phase 3 — Wooble Lang v2 (главная киллер-фича)

Цель: сделать .wbl настолько мощным, чтобы он заменил uBlock, Stylus, Dark Reader и менеджеры сессий — занимая килобайты вместо сотен мегабайт.

- **Инъекция CSS и UserScripts в страницы Servo (wooble-lang, wooble-engine):**
  - [x] `tab.inject_css("...")` и `tab.inject_js("...")` применяются к документу Servo.
  - [x] Инъекция на ранней стадии загрузки через `UserContentManager` + `UserScript` и `UserStyleSheet` (до выполнения inline-скриптов `<body>`).
- **Очистка трекинг-параметров и заголовки (wooble-lang, wooble-engine):**
  - [x] `url.strip_tracking()` удаляет utm_*, fbclid, gclid и yclid при навигации.
  - [x] `tab.set_zoom(115)` в хуке on tab.open.
  - [x] Настройка `user_agent` по домену из хука `on tab.open` (`tab.set_user_agent("...")` — HTTP-заголовок + `navigator.userAgent`).
- **Быстрые внешние списки блокировки (wooble-lang, wooble-core):**
  - [x] Директива `blocklist "filters/easylist.txt"` загружает доменные правила и исключения.
  - [x] Дисковый кэш доменных правил рядом со списком в `.wooble-cache`.
  - [x] Замер памяти на полном наборе списков (EasyList + EasyPrivacy + Peter Lowe + StevenBlack: 188 491 домен, 4,19 МиБ в куче, 23,3 байт/домен, 191 нс/запрос). [Отчёт](docs/BENCHMARKS.md)
- **Модульные конфиги и виджеты статуса:**
  - [x] Поддержка `import "themes/nord.wbl"` для тем, фильтров и хоткеев.
  - [x] Настраиваемые плашки в HUD через блок `status_bar { ... }`.

### Phase 4 — Железный контроль ОЗУ, GPU и приватности

Цель: довести экономию ресурсов до уровня, на котором Wooble заметно обходит Chrome на слабых ноутбуках и в сценарии «50+ вкладок».

- **RAM Budget Guard (memory { ram_budget: 512mb }) (wooble-lang, wooble-core):**
  - [x] Контроль RSS, гибернация старых фоновых вкладок и очистка HTTP-кэша Servo при превышении бюджета.
- **Умная гибернация с превью и сохранением скролла (wooble-core, wooble-engine, wooble-ui):**
  - [x] Перед уничтожением WebView сохраняется последнее измеренное смещение страницы и превью размером до 160×100 из последнего кадра.
- **Опциональный Hybrid GPU-режим для тяжёлых вкладок (wooble-engine, wooble-lang):**
  - По умолчанию — SoftwareRenderingContext (0% GPU).
  - [x] Опция в `.wbl` (`tab.set_renderer(gpu)` / `tab.set_renderer(software)`) для аппаратного ускорения отдельных сайтов через `HardwareRenderingContext` с автооткатом на `SoftwareRenderingContext`.
- **Приватные вкладки / Ephemeral Workspace (wooble-core, wooble-storage):**
  - [x] Приватное окно с одним временным Workspace запускается в отдельном процессе Servo и пропускает SQLite-профиль.
  - [x] Приватное пространство в одном окне с обычными вкладками (`+ Private` / `workspace.private_toggle()`, изолированный временный воркер `--private-engine`, полная изоляция storage/cookies и очистка при закрытии).

### Phase 5 — Полировка UI/UX (уровень Arc / Zen / Zed)

Цель: сделать интерфейс таким, в котором реально хочется остаться на каждый день.

- [x] Фавиконки вкладок из Servo с LRU-кэшем текстур 16×16.
- [x] Подсказки открытых вкладок, закладок и истории, быстрый поиск из адресной строки.
- [x] Поиск по странице через Ctrl+F с выделением текущего совпадения.
- [x] Перестановка вкладок, перенос между Workspaces и открытие в Split View перетаскиванием.
- [x] `wooble://start` показывает недавние закладки, экономию ОЗУ, число заблокированных запросов и переключатель предпросмотра тем.

### Phase 6 — Release-сборка, бенчмарки и выпуск MVP v0.1

Цель: проверить всё на реальном вебе, зафиксировать цифры против Chrome и упаковать стабильный релиз.

- **Оптимизация релиза (Cargo.toml):**
  - [x] `[profile.release]` с lto = "thin", strip = true и panic = "abort".
  - [x] `declare_surfman!()` и иконка Windows, встроенная через rc.exe.
- **Smoke-тест-матрица реальных сайтов:**
  - [x] Прогнать матрицу из девяти публичных сайтов (9/9 пройдено). [Результаты](docs/BENCHMARKS.md)
  - [x] Выяснено и исправлено зависание загрузки GitHub (`DummyPlayer` в `servo-media-dummy` не снимал `LoadBlocker(LoadType::Media)` на `<video preload="metadata">`): теперь `github.com` полностью загружается за ~2,0 с.
- **Бенчмарк-отчёт Wooble vs Chrome:**
  - [x] Сравнить RSS, CPU, счётчики GPU и время готовности headless-движка на 1 / 10 / 30 вкладках. [Отчёт](docs/BENCHMARKS.md)
  - [x] Подтверждены KPI холодного оконного запуска (`wooble://start`: 187–235 мс < 250 мс, 43,4 МиБ приватный USS / 78,1–78,4 МиБ общий RSS с драйвером OpenGL) и простоя браузера с интерфейсом (0,00–0,03% CPU, 0% GPU Engine). [Отчёт](docs/BENCHMARKS.md)
- **Упаковка и документация:**
  - [x] Портативный архив `dist/Wooble-v0.0.1-beta-win64.zip` с поддержкой `--portable` и системного профиля `%LOCALAPPDATA%\Wooble`.
  - [x] Краткий справочник Wooble Lang и 5 встроенных тем.

### Phase 7 — v0.2: Глубокий тюнинг ОЗУ Servo, стабильность профиля и ежедневный UX уровня Chrome (Выполнено)

Цель: устранить реальные источники раздувания памяти на тяжёлых сайтах (SPA, YouTube, десятки вкладок) и закрыть повседневные пробелы относительно Chrome.

- **Жёсткий низкопамятевый тюнинг Servo 0.9.0 и возврат памяти ОС (wooble-engine, wooble-core):**
  - [x] Профиль Servo (`config_dir`) и дисковый WAL HTTP-кэш (64 МиБ) привязаны к профилю Wooble (`%LOCALAPPDATA%\Wooble\servo` / `WoobleProfile\servo`) — cookies, логины, localStorage, HSTS и кэш сохраняются между запусками без мусора `bottles/` в рабочей папке.
  - [x] Урезан bfcache (`session_history_max_length: 2` вместо 20), сжатый in-RAM HTTP-кэш (`800` вместо `5000`), агрессивный per-zone GC SpiderMonkey (`js_mem_gc_empty_chunk_count_min: 0`, потолок `js_mem_max` от `ram_budget`), компактные пулы потоков.
  - [x] Немедленное освобождение 8–15 МиБ RGBA-кадров (`live.frame`) и OpenGL-текстур (`page_textures`) при уходе вкладки в фон + сжатые RGB565-превью спящих вкладок (≤ 20 КиБ вместо 64 КиБ).
  - [x] Windows heap compaction + working-set trim (`HeapCompact` + `SetProcessWorkingSetSize`) после гибернации и при превышении `ram_budget`; `RamMonitor` учитывает RSS дочернего `--private-engine`.
  - [x] Дефолтный `ram_budget: 512mb`, очистка трекинг-параметров (`url.strip_tracking()`) и расширенный встроенный список из ~180 рекламных/трекерных доменов в `wooble.wbl` и `trackers.rs`.
- **Оптимизация рендера, медиа, загрузок и форм (wooble-engine, wooble-core, wooble-storage):**
  - [x] Убран 3×/сек `window.scrollY` JS-eval на видео, `youtube_*.js` ограничены доменом YouTube, `svg_fix.js` переведён на инкрементальный `MutationObserver`, переиспользуется RGBA-буфер приватного IPC.
  - [x] Реальный `MediaSession` (`notify_media_session_event` → авто-детекция `has_audio` + автопауза фона при `suspend_media_in_bg`).
  - [x] Авторизованные загрузки с передачей cookies/User-Agent/Referer из Servo + распознавание `response-content-disposition=attachment`.
  - [x] Защита вкладок с несохранённым вводом в формах от автогибернации по таймауту + сохранение `scroll_y` и истории Назад/Вперёд в SQLite (схема v6).
- **Ежедневный UX уровня Chrome (wooble-ui, wooble-core, wooble-lang):**
  - [x] Task Manager & Live Memory Profiler (`Shift+Esc`) с живой разбивкой памяти Servo (`create_memory_report`: JS, WebRender, Image Cache, HTTP Cache, DOM/Layout) и кнопкой `Trim OS RAM`.
  - [x] Полноэкранный режим страниц (`notify_fullscreen_state_changed`, выход по `Esc`), диалоги разрешений (`request_permission`) и HTTP-авторизации (`request_authentication`), всплывающий статус URL при наведении (`notify_status_text_changed`).
  - [x] `Ctrl+Shift+T` (восстановление закрытых вкладок), `Ctrl+1..9`, `Ctrl+Tab` / `Ctrl+Shift+Tab`, компактный поповер настроек сайта в адресной строке вместо отладочной полосы над каждой страницей.
  - [x] Реалистичный тяжёлый SPA/JS-heap бенчмарк (`--benchmark-heavy=N` / `scripts/benchmark.py --heavy`).

### Phase 8 — v0.3: «Экстремальный движок» — нативный GC, косметический Adblock, Shared Memory и Single-Instance (Выполнено)

Цель: дожать потребление ОЗУ и отзывчивость движка до предельного уровня для ежедневного браузера без тяжёлых расширений и дублей процессов.

- **Нативный сигнал Memory-Pressure прямо внутрь Servo 0.9.0 (`servo`, `servo-script`, `wooble-engine`, `wooble-core`):**
  - [x] Реализован `Servo::trigger_memory_pressure()` → `script::request_memory_pressure_gc()`: принудительный `JS_GC(GCReason::API)` в SpiderMonkey, рассылка `TriggerGarbageCollection` через Constellation на все script-потоки и воркеры, очистка `image_cache` неактивных документов, `clear_session_history()` скрытых WebView и сброс HTTP-кэша.
  - [x] Автоматически срабатывает при превышении `ram_budget`, массовой гибернации (`HibernateOthers`) и по кнопке `Trigger Servo GC & Trim RAM` в Task Manager (`Shift+Esc`), включая дочерний `--private-engine`.
- **Косметический Adblock (уровень uBlock Origin) и автообновлятор фильтров (`wooble-lang`, `wooble-core`, `wooble-engine`, `wooble-ui`):**
  - [x] Парсер и бинарный кэш `.wooble-cache` v3 с поддержкой косметических правил `##selector`, `domain##selector`, `domain#@#selector` и защитой от процедурного синтаксиса uBlock.
  - [x] Инъекция косметических правил через чистый `UserStyleSheet` (`https://wooble.local/cosmetic.css`, работает даже с выключенным JS, без утечки в JS-кучу) в обычных и приватных вкладках.
  - [x] Фоновый потоковый загрузчик EasyList + EasyPrivacy + Peter Lowe в `<profile>/filters/` с кнопкой `Update EasyList` в Network Shield и командой в `Ctrl+K`.
- **Windows Shared Memory для кадров приватного пространства (`wooble-engine`):**
  - [x] Передача RGBA-кадров из `--private-engine` через `CreateFileMappingW` / `MapViewOfFile` с тройной буферизацией, lock-free seqlock-защитой от разрывов, динамическим ростом буфера и мгновенным `ReleaseShm` при скрытии/закрытии приватных вкладок.
- **Single-Instance Windows Named Pipe и запуск ссылок из CLI (`src/single_instance.rs`, `src/main.rs`, `wooble-ui`):**
  - [x] Профильно-изолированный канал `\\.\pipe\WoobleBrowser-<hash>`: повторный запуск Wooble с URL или локальным файлом передаёт их в активное окно, пробуждает `egui` и завершается за миллисекунды без запуска второго процесса Servo.

### Phase 9 — v0.4: «Переезд с Chrome» — миграция профилей, Reader Mode, нативные History/Bookmarks и Windows Default Browser (Выполнено)

Цель: сделать переход с Chrome / Edge / Brave максимально безболезненным за 1 клик и добавить ключевые повседневные функции с нулевым расходом памяти на служебные экраны.

- **1-клик миграция из Chrome / Edge / Brave / Vivaldi / Opera / Yandex (`wooble-storage`, `wooble-core`, `wooble-ui`):**
  - [x] Автоматическое обнаружение локальных профилей Chromium-браузеров (`Default`, `Profile *`).
  - [x] Импорт нативного `Bookmarks` JSON с сохранением иерархии папок (`Folder/Subfolder`) и безопасный импорт SQLite `History` через временный снапшот (работает даже при открытом Chrome/Edge, с конвертацией WebKit-времени в Unix).
- **Нативные zero-RAM страницы `wooble://history` и `wooble://bookmarks` (`wooble-ui`, `wooble-core`, `wooble-storage`):**
  - [x] `wooble://history` (`Ctrl+H`): мгновенный поиск по FTS5, счётчик визитов, относительные/календарные даты, удаление записей и очистка истории (0 КБ памяти Servo WebView).
  - [x] `wooble://bookmarks` (`Ctrl+Shift+O`): поиск по FTS5, фильтрация по папкам, встроенное редактирование папок и тегов, импорт/экспорт HTML/JSON и меню импорта из Chrome/Edge.
  - [x] Панель быстрого перехода и миграции на `wooble://start`.
- **Встроенный Reader Mode (`Alt+R` + кнопка в адресной строке) (`wooble-engine`, `wooble-core`, `wooble-ui`):**
  - [x] Автоматическое извлечение основного текста статьи (`reader_mode.js`), чистая вёрстка, выбор размера шрифта (`A-`/`A+`) и тем (`Dark`/`Sepia`/`Light`), возврат на исходную страницу без перезагрузки (работает и в обычном, и в приватном воркере).
- **Регистрация браузером по умолчанию в Windows (`wooble-core`, `src/main.rs`, `wooble-ui`):**
  - [x] Per-user регистрация в `HKCU` (`RegisteredApplications`, `StartMenuInternet\Wooble`, `WoobleHTML`/`WoobleURL`) без прав администратора + `SHChangeNotify` + открытие системных настроек `ms-settings:defaultapps` (из `wooble://start`, `Ctrl+K` и флага `--register-default-browser`).

## Рекомендуемый порядок старта прямо сейчас


> [!TIP]
> Главное правило скорости разработки: пока делаем Phase 2 (SQLite) и Phase 3 (.wbl v2), тестируем их через быстрый cargo test за 2–4 секунды (без пересборки Servo), а --features servo-backend пересобирает только тонкий адаптер wooble-engine за ~5 секунд (потому что сам servo 0.9.0 уже закэширован в target/).
