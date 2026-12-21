# Wooble

Нативный браузер для Windows на Rust и Servo с собственным языком настройки `.wbl`. Приватный репозиторий команды HuhDept.

## Получить и собрать

```powershell
git clone https://github.com/HuhDept/Wooble.git
```

Нужны Rust (MSVC), Visual Studio Build Tools, LLVM, Ninja, Python и SDK GStreamer 1.28.10. Подробности: [docs/WINDOWS.md](docs/WINDOWS.md).

```powershell
.\scripts\package.ps1
```

Команда выполняется из Visual Studio Developer Command Prompt и создаёт `dist/Wooble-v0.1.0-win64.zip`. Первая сборка долгая: Servo компилируется с нуля.

## Разработка

Карта кода, команды тестов и известные проблемы: [AGENTS.md](AGENTS.md). Язык настройки: [docs/WOOBLE-LANG.md](docs/WOOBLE-LANG.md).
