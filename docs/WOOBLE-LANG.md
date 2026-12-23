# Wooble Lang

Wooble читает `wooble.wbl` рядом с программой. Файл из рабочей папки используется, только если сама программа лежит внутри неё, как `target/debug` в репозитории: иначе страница, открытая из «Загрузок», подхватила бы чужую конфигурацию. `Ctrl+E` открывает настройки. На странице **Внешний вид и память** темы, цвета, вкладки, размеры и лимиты меняются мышью: изменение видно сразу и записывается в файл, где затрагивает только своё поле, поэтому правила, комментарии и сочетания клавиш остаются вашими. Последние изменения можно отменить. На странице **Код** редактируется весь файл.

```wbl
memory {
    hibernate_after: 3m
    max_active_tabs: 4
    ram_budget: 512mb
    keep_alive: ["music.*", "localhost"]
}

status_bar {
    memory: true
    downloads: true
    shield: true
}

on request where resource_type == "document" { url.strip_tracking() }

site "example.com" {
    zoom: 115
    css: """
        body { max-width: 68rem; margin: auto; }
    """
}

search "w" => "https://ru.wikipedia.org/w/index.php?search=%s"

command "Утро" => {
    tabs.open("mail.google.com")
    tabs.open("github.com")
}

bind "Ctrl+K"       => palette.toggle()
bind "Ctrl+Shift+P" => workspace.private_toggle()
```

## Настройки сайта

`site "example.com" { … }` действует на домен и все его поддомены. Вместо одного домена можно дать список: `site ["youtube.com", "twitch.tv"] { renderer: gpu }`. Домен пишется без `https://` и пути, со звёздочкой он становится шаблоном: `"music.*"`.

| Поле | Что делает |
| --- | --- |
| `zoom: 115` | масштаб в процентах, от 50 до 300 |
| `js: false` | выключает JavaScript |
| `css: "…"` | добавляет стили |
| `script: "…"` | выполняет скрипт в начале загрузки |
| `sleep: false` | не усыпляет вкладки сайта |
| `renderer: gpu` | видеоадаптер: `gpu` или `software` |
| `user_agent: "…"` | свой `User-Agent` |

Когда нужны условия, то же самое делает правило `on tab.open` (см. ниже).

## Поиск

`search "https://ya.ru/search/?text=%s"` меняет поисковик адресной строки, без этой строки работает DuckDuckGo. `search "w" => "https://ru.wikipedia.org/w/index.php?search=%s"` добавляет поиск по слову: `w ёжик` в адресной строке или в `Ctrl+K` ищет ёжика в Википедии. На место `%s` подставляется запрос.

## Команды и клавиши

`command "Название" => действие` добавляет строку в палитру `Ctrl+K`, `bind "Ctrl+1" => действие` вешает действие на клавиши. Несколько действий пишутся в фигурных скобках и выполняются по порядку.

- **Вкладки:** `tabs.open("адрес или запрос")`, `tabs.new()`, `tabs.close()`, `tabs.reopen()`, `tabs.next()`, `tabs.prev()`, `tabs.pin_toggle()`, `tabs.hibernate()`, `tabs.hibernate_others()`.
- **Открытая страница:** `tab.set_zoom(150)`, `tab.set_js(false)`, `tab.inject_css("…")`, `tab.inject_js("…")`.
- **Пространства:** `workspace.open("Dev")`, `workspace.private_toggle()` открывает приватное пространство в том же окне: это отдельный временный процесс Servo без записи в SQLite.
- **Переходы:** `nav.back()`, `nav.forward()`, `nav.reload()`, `nav.focus_url()`, `nav.history()`, `nav.bookmarks()`.
- **Окно:** `palette.toggle()`, `config.toggle()`, `view.split_toggle()`, `view.sidebar_toggle()`, `view.zen_toggle()`, `view.reader_toggle()`, `view.task_manager()`, `notify("текст")`.

Сочетание в `bind` срабатывает только с указанными клавишами: `Ctrl+T` не перехватывает `Ctrl+Shift+T`. Исключение — знаки вроде `+` и `/`, которым на некоторых раскладках нужен Shift.

## Правила

Правило `on событие where условие { действия }` бывает трёх видов: `on request` (запрос страницы или её части), `on tab.open` (открытие страницы), `on tab.idle(3m)` (вкладка простаивает в фоне). Внутри правила работают `if`, `else if` и `else`:

```wbl
let reading = ["/docs", "/wiki"]

on request where resource_type == "document" and host.in_domain("reddit.com") {
    redirect(url.replace("www.reddit.com", "old.reddit.com"))
}

on tab.open where host.in_domain("example.com") {
    if path.starts_with(reading) {
        tab.inject_css("body { font-size: 120%; }")
    } else {
        tab.inject_css("aside { display: none; }")
    }
}

on tab.idle(30m) where tab.pinned { notify("Давно не открывали: " + tab.title) }
```

- **Условия:** `==`, `!=`, `<`, `<=`, `>`, `>=`, `and`, `or`, `not`.
- **Проверки строк:** `.in_domain("example.com")` (домен и поддомены), `.matches("*.news.*")` (шаблон), `.contains("…")`, `.starts_with("…")`, `.ends_with("…")`. Каждая принимает и список, тогда достаточно одного совпадения. `host.is_tracker()` узнаёт счётчики и рекламу.
- **Текст:** `"a" + "b"` склеивает строки и числа, `.replace("что", "на что")` заменяет. Текст в тройных кавычках `"""…"""` занимает сколько угодно строк и берётся как есть, без экранирования.
- **Константы:** `let имя = значение`, в том числе список.
- **В `on request`:** данные `host`, `url`, `path`, `resource_type`, `is_third_party`, действия `block()`, `allow()`, `redirect("…")`, `url.strip_tracking()`, `notify("…")`. Действует первое решение, перенаправление страницы на неё саму не выполняется. Перенаправляются только страницы, а не их части.
- **В `on tab.open` и `on tab.idle`:** данные `host`, `url`, `path`, `tab.title`, `tab.audio`, `tab.pinned`, `tab.js`, `tab.idle_secs`. Масштаб и JavaScript правило меняет при переходе на другой сайт, а стили и скрипты добавляет на каждой странице.

## Файлы и списки

`import "themes/local.wbl"` подключает отдельный файл конфигурации. `blocklist "filters/domains.txt"` читает домены, строки hosts и доменные правила EasyList/ABP вида `||example.com^`, `||example.com^$all|document`, `||example.com^$third-party` (блокируется только на чужих сайтах) и `@@||example.com^`. Условие `host.is_tracker()` ловит рекламу и счётчики внутри страниц, но не саму страницу: `ads.google.com` или `analytics.google.com` откроются, если перейти туда самому. Списки хранятся в компактном плоском буфере с бинарным поиском без выделений и кэшируются на диске в `.wooble-cache`. Пути считаются относительно файла с директивой.

## Действия со страницей

В `on tab.open` доступны:
- `tab.inject_css("…")` и `tab.inject_js("…")` — применяются на ранней стадии загрузки документа Servo через `UserContentManager` (`UserStyleSheet` + `UserScript`, до выполнения inline-скриптов в `<body>` и `DOMContentLoaded`). Используйте скрипты из источников, которым доверяете.
- `tab.set_user_agent("…")` — задаёт HTTP-заголовок `User-Agent` и `navigator.userAgent` для выбранных доменов.
- `tab.set_renderer(gpu)` / `tab.set_renderer(software)` — выбирает видеоадаптер для сайта: `gpu` — производительный, `software` (по умолчанию) — энергосберегающий. Имя `software` историческое: страницы в обоих режимах рисует OpenGL.
- `tab.set_js(false)` и `tab.set_zoom(115)` — управление JavaScript и масштабом страницы.

## Сон вкладок

`on tab.idle(3m) where !tab.audio and !tab.pinned { tab.hibernate() }` усыпляет подходящие фоновые вкладки. Действия `on tab.idle` выполняются один раз за период простоя, новый период начинается после возврата на вкладку. `ram_budget` — порог частной памяти (private bytes) основного процесса и отслеживаемых дочерних процессов, без памяти видеодрайвера основного процесса, для очистки и гибернации фоновых вкладок, а не жёсткий предел памяти. Активная вкладка может превысить его. Вкладка с несохранённым текстом в форме не усыпляется ни при превышении, ни по команде. Значение `false` отключает этот порог.

## Тема

Поле `tabs` темы задаёт раскладку: `vertical(width: 224, autohide: false)` — боковая панель, `horizontal` — полоса вкладок сверху, `folders` — вкладки-папки, где рамка окна красится в цвет пространства (у первого это `accent` темы).

Встроенные темы лежат карточками вверху настроек. Выбранная тема заменяет в файле блок `theme` целиком и ничего больше. Если тему задаёт файл, подключённый через `import` после этого блока, он важнее: настройки об этом предупредят.
