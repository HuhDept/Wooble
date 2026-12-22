# Wooble Lang

Wooble читает `wooble.wbl` рядом с программой. Файл из рабочей папки используется, только если сама программа лежит внутри неё, как `target/debug` в репозитории: иначе страница, открытая из «Загрузок», подхватила бы чужую конфигурацию. `Ctrl+E` открывает редактор, в котором можно проверить, применить и сохранить конфигурацию.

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

on tab.open where host == "example.com" {
    tab.set_zoom(115)
    tab.set_user_agent("Wooble/0.1 (Custom)")
    tab.set_renderer(gpu)
    tab.inject_css("body { max-width: 68rem; margin: auto; }")
    tab.inject_js("console.log('early user script');")
}

bind "Ctrl+K"       => palette.toggle()
bind "Ctrl+Shift+P" => workspace.private_toggle()
```

`import "themes/local.wbl"` подключает отдельный файл конфигурации. `blocklist "filters/domains.txt"` читает домены, строки hosts и доменные правила EasyList/ABP вида `||example.com^`, `||example.com^$all|document`, `||example.com^$third-party` (блокируется только на чужих сайтах) и `@@||example.com^`. Условие `host.is_tracker()` ловит рекламу и счётчики внутри страниц, но не саму страницу: `ads.google.com` или `analytics.google.com` откроются, если перейти туда самому. Списки хранятся в компактном плоском буфере с бинарным поиском без выделений и кэшируются на диске в `.wooble-cache`. Пути считаются относительно файла с директивой.

В `on tab.open` доступны:
- `tab.inject_css("…")` и `tab.inject_js("…")` — применяются на ранней стадии загрузки документа Servo через `UserContentManager` (`UserStyleSheet` + `UserScript`, до выполнения inline-скриптов в `<body>` и `DOMContentLoaded`). Используйте скрипты из источников, которым доверяете.
- `tab.set_user_agent("…")` — задаёт HTTP-заголовок `User-Agent` и `navigator.userAgent` для выбранных доменов.
- `tab.set_renderer(gpu)` / `tab.set_renderer(software)` — выбирает видеоадаптер для сайта: `gpu` — производительный, `software` (по умолчанию) — энергосберегающий. Имя `software` историческое: страницы в обоих режимах рисует OpenGL.
- `tab.set_js(false)` и `tab.set_zoom(115)` — управление JavaScript и масштабом страницы.

В `bind` поддерживается действие `workspace.private_toggle()`, открывающее или переключающее изолированное приватное пространство в том же окне (изолированный временный процесс Servo без записи в SQLite).

`on tab.idle(3m) where !tab.audio and !tab.pinned { tab.hibernate() }` усыпляет подходящие фоновые вкладки. Действия `on tab.idle` выполняются один раз за период простоя, новый период начинается после возврата на вкладку. `ram_budget` — порог частной памяти (private bytes) основного процесса и отслеживаемых дочерних процессов, без памяти видеодрайвера основного процесса, для очистки и гибернации фоновых вкладок, а не жёсткий предел памяти. Активная вкладка может превысить его. Вкладка с несохранённым текстом в форме не усыпляется ни при превышении, ни по команде. Значение `false` отключает этот порог.

Пять встроенных тем доступны в меню **Theme preview** на стартовой странице и в редакторе. Предпросмотр меняет оформление текущего окна. В редакторе тема заменяет только блок `theme`: правила, лимиты и сочетания клавиш остаются вашими.

Сочетание в `bind` срабатывает только с указанными клавишами: `Ctrl+T` не перехватывает `Ctrl+Shift+T`. Исключение — знаки вроде `+` и `/`, которым на некоторых раскладках нужен Shift.
