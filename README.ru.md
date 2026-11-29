<p align="center">
  <img src="docs/images/openanima_logo.png" alt="OpenAnima Logo" width="160" />
</p>

# OpenAnima

<p align="center">
  <b>Монолитный движок оверлеев и интерактивных питомцев на чистом Rust для Windows. Без зависимостей, без лагов, ~7 МБ.</b>
</p>

<p align="center">
  <a href="README.md">English</a> • <a href="README.ru.md"><b>Русский</b></a>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Rust-1.80+-DEA584?logo=rust" alt="Rust" />
  <img src="https://img.shields.io/badge/Renderer-CPU%202D%20%2B%20Win32%20DWM-2ea44f" alt="CPU Software UI + Win32" />
  <img src="https://img.shields.io/badge/Platform-Windows%2010%20%2F%2011-0078D4?logo=windows" alt="Platform" />
  <img src="https://img.shields.io/badge/License-MIT-green.svg" alt="MIT License" />
  <a href="https://github.com/fobakic/OpenAnima/releases"><img src="https://img.shields.io/github/v/release/fobakic/OpenAnima?color=blue" alt="GitHub Release" /></a>
  <a href="https://hub.xerj.org/contributors/fobakic"><img src="https://hub.xerj.org/contributors/fobakic/badge.svg" alt="XERJ Corpus Hub contributor" /></a>
</p>

---

## О проекте

**OpenAnima** — свободная, сверхлёгкая альтернатива громоздким коммерческим движкам оверлеев и питомцев рабочего стола (вроде `AnimaEngine` из Steam).

Старые приложения на Python/Qt/Web занимают гигабайты, поднимают отдельные процессы на каждую анимацию, подтягивают GPU-драйверы (`nvoglv64.dll` / `atio6axx.dll`) в память, текут по RAM и дают микрофризы в играх.

**OpenAnima** теперь — это **единый нативный Rust-монолит (`~7.1 МБ`)** без единой внешней зависимости:
* **Чистый CPU 2D интерфейс (`winit` + `softbuffer` + `egui_software_backend`)**: пиксель-арт дизайн с **6 темами оформления**, ноль GPU ICD DLL в памяти, `~10–15 МБ` RAM в работе и жёсткий сброс памяти при сворачивании в трей.
* **Win32 Layered Overlay Engine (`UpdateLayeredWindow`)**: честная попиксельная альфа (32-bit premultiplied BGRA) поверх любых DirectX / Vulkan игр и окон, zero-copy потоковое декодирование через `mmap` (`PNG`, `JPG`, `GIF`, `APNG`, `WebP`) и аллокатор `mimalloc`.
* **Headless-режим (`--headless`)**: локальный Named Pipe (`\\.\pipe\openanima-core-v1`) для подключения доп. приложений и внешнего управления оверлеями, питомцами и триггерами.

---

## Ключевые возможности

### Оверлеи, Хромакей-студия и Физика
- **Прозрачные оверлеи без рамок:** клик насквозь (`Click-through`), режим поверх всех окон (корректно уступает контекстным меню, системным меню Windows Shell и полноэкранным играм), сглаживание (bilinear) или чёткий пиксель-арт (nearest-neighbor), зеркальное отражение.
- **Физика и бросок мышью:** гравитация, перетаскивание, инерция и отскок от панели задач и краёв мультимониторного рабочего стола.
- **Хромакей-студия в реальном времени:** заливка фона снаружи (`contiguous` flood-fill), пипетка цвета, допуск, мягкость краёв (`feather`) и защита внутренних деталей (глаз, надписей) от вырезания.
- **Пиксельные GDI-меню:** единое тематическое контекстное меню для оверлеев, питомцев и трея с мгновенным переключением языка (`RU` / `EN`).

### Интерактивные питомцы `.opanim` и Blueprints-граф
- **7 состояний питомца в пакете `.opanim`:** `Idle`, `Walk`, `Fall`, `Sleep`, `Flip`, `Jump`, `Drag`.
- **Деревья поведения и пресеты:** убегание от курсора, сидение на верхней рамке активного окна, настраиваемые реакции на клик (`Jump`, `Flip`, `Sleep Toggle`).
- **Blueprint-граф в стиле Unreal Engine + Упаковщик `.opanim`:** визуальный редактор узлов событий (`OnTick`), условий, векторов движения и кастомных визуальных эффектов (`Unique FX`) прямо во вкладке *Инструменты*.

### Хаб сообщества (OpenAnima-Hub) и модульный AI
- **Встроенный клиент [OpenAnima-Hub](https://github.com/fobakic/OpenAnima-Hub):** просмотр, поиск, превью и установка `PNG`, `JPG`, `GIF`, `APNG` и питомцев `.opanim` в один клик + встроенный **мастер подготовки PR-публикации** (проверка до `25 МБ`, автогенерация `.meta.json` и превью для `.opanim`).
- **Модульное удаление фона на базе ИИ (`Rembg / ONNX`):** базовый `.exe` остаётся ~7 МБ, а окружение (`uv` + Python 3.11 + `onnxruntime` + `isnet-anime` / `u2net` / `u2netp`) докачивается в `Packages/ai-bg-remover/.venv` только по кнопке пользователя. Поддерживает статику, многокадровые GIF/APNG и `Alpha matting`.

### Конвертер MP4 → APNG, Триггеры экрана и Win32-хоткеи
- **Конвертер MP4 → оптимизированный APNG (WMF):** аппаратное декодирование видео без ffmpeg, упаковка diff-подкадров и 3 режима обработки фона: **Нет**, **Хромакей** (вырезание *до* даунскейла + авто-цвет по углам видео + допуск) и **AI (ONNX)**.
- **Триггеры экрана (`aHash` / `dHash`):** загрузка паков шаблонов (Trigger Pack), мониторинг области экрана в реальном времени и автозапуск привязанного оверлея или питомца при совпадении (`TriggerFired`).
- **Нативные глобальные хоткеи Win32:** мгновенное переключение профилей (`Gaming`, `Work`, `Chill`, `Default`) через `RegisterHotKey` / `WM_HOTKEY` даже из трея, с живым индикатором конфликтов клавиш в Настройках.

---

## Сравнение с оригиналом (Steam AnimaEngine)

| Параметр | Оригинал (`AnimaEngine`, Steam AppID 3474900) | **OpenAnima (Чистый Rust)** | Преимущество |
| :--- | :--- | :--- | :--- |
| **Размер на диске** | ~3 005 МБ *(3.0 ГБ)* | **~7.1 МБ** *(Standalone)* / **~2.9 МБ** *(ZIP)* | **В ~420–1000 раз меньше** |
| **Процессы в системе** | Отдельный `python.exe` на оверлей + GUI | **1 единый нативный `.exe`** | Чистый диспетчер задач |
| **Потребление RAM** | 300–600+ МБ *(с костылём `memoryClean.exe`)* | **~16.5 МБ** *(3 оверлея + `UNIQUE+` питомец в 1 процессе)* | **В 20–40 раз меньше** |
| **Влияние на FPS в играх** | Просадки и микрофризы (Python GIL) | **0% влияния на FPS** | Без задержек в DX/Vulkan |
| **Удаление фона** | Отдельная утилита с пересохранением | **Живой Хромакей + опциональный ONNX AI** | Для однотонного и сложного фона |
| **Зависимости** | Steam, Python 3.10, PySide6, ffmpeg | **Ничего не требуется** *(AI ставится по желанию)* | Запустил и работает |
| **Лицензия** | Платная проприетарная | **MIT (открытый код)** | 100% свобода |

---

## Скриншоты и демонстрация

### 1. Живые оверлеи, `.opanim` питомцы и реальный замер RAM
Всё работает внутри **одного процесса `OpenAnima`** (CPU 2D UI + Win32 Layered Overlay Engine + среда питомцев):
- **4 активных оверлея** (3 Мегумин + 1 питомец `UNIQUE+` `.opanim`): **`16.5 МБ` RAM**
- **5 активных оверлеев** (3 Мегумин + 2 интерактивных питомца — `UNIQUE+ FLIP` и `PET WALK`): **`20.9 МБ` RAM**, `0.3%` CPU — всё ещё меньше пустого Диспетчера задач (`21.7 МБ`) и в 2 раза меньше Проводника (`43.5 МБ`)!

| 4 оверлея + питомец (`16.5 МБ RAM`) | 5 оверлеев + 2 питомца (`20.9 МБ RAM`) |
| :---: | :---: |
| ![OpenAnima 16.5 МБ RAM](docs/images/openanima_desktop_benchmark.png) | ![OpenAnima 5 оверлеев 20.9 МБ RAM](docs/images/openanima_desktop_5overlays_20mb.png) |

---

### 2. Библиотека «Оверлеи» (`EN` и `RU`, тема Nord Frost)
Пиксель-арт сетка карточек на чистом CPU с живыми слайдерами масштаба и прозрачности, Хромакей-**Студией** и запуском **AI**-вырезания фона прямо с карточки:

| Английский интерфейс | Русский интерфейс |
| :---: | :---: |
| ![OpenAnima Overlays EN](docs/images/openanima_library_en.png) | ![OpenAnima Overlays RU](docs/images/openanima_library_ru.png) |

---

### 3. Интерактивные питомцы `.opanim` и живые состояния
Одновременная работа нескольких `.opanim`-паков (`test_pet_basic` и `test_pet_unique`) с автоматическим переключением состояний (`IDLE`, `FALL`, `FLIP`, `WALK`, `SLEEP`, `JUMP`, `DRAG`), гравитацией и отскоком:

| Русский интерфейс (`IDLE` + `FALL`) | Английский интерфейс (`UNIQUE+ FLIP` + `IDLE`) |
| :---: | :---: |
| ![OpenAnima Pets RU](docs/images/openanima_pets_ru.png) | ![OpenAnima Pets EN](docs/images/openanima_pets_en.png) |

---

### 4. Визуальный Blueprint-граф (в стиле Unreal Engine)
Встроенный редактор логики поведения и эффектов питомцев: связывайте `Event Tick` -> `Branch (If)` -> `Cursor Near?` / `Active Window Open?` -> `FX: Shake` -> `Flee Cursor` / `Perch Window` и экспортируйте готовый `.opanim`:

<p align="center">
  <img src="docs/images/openanima_blueprint_graph.png" alt="OpenAnima Blueprint-граф в стиле Unreal Engine" width="90%" />
</p>

---

### 5. Хаб сообщества (`OpenAnima-Hub`)
Встроенный каталог для скачивания в 1 клик `PNG`, `JPG`, `GIF`, `APNG`, питомцев `.opanim`, а также опциональных модулей (`AI Background Removal v0.2.1`):

| Хаб сообщества (`RU`) | Community Hub (`EN`) |
| :---: | :---: |
| ![OpenAnima Хаб сообщества RU](docs/images/openanima_hub_ru.png) | ![OpenAnima Community Hub EN](docs/images/openanima_hub_en.png) |

---

### 6. Инструменты создателя, Триггеры экрана и MP4 → APNG конвертер (`AI / Хромакей`)
Все инструменты в одном месте: Упаковщик `.opanim` и Blueprints-граф, Хромакей-студия, аппаратный WMF **конвертер MP4 → APNG** с режимами **`Нет | Хромакей | AI (ONNX)`**, модульный AI-вырезатель и **Триггеры экрана (`aHash` / `dHash`)**:

| Инструменты (`RU`) | Creator Tools (`EN`) |
| :---: | :---: |
| ![OpenAnima Tools RU](docs/images/openanima_tools_ru.png) | ![OpenAnima Tools EN](docs/images/openanima_tools_en.png) |

<p align="center">
  <img src="docs/images/openanima_converter_ai.png" alt="Конвертер MP4 в APNG с режимом AI ONNX" width="58%" />
</p>

---

### 7. Сравнение со старым оригиналом (`Steam AnimaEngine`)
Для визуального сравнения — интерфейс коммерческого оригинала на Python/PySide6:

| Мастерская оригинала | Инструменты оригинала |
| :---: | :---: |
| ![Original GUI](docs/images/original_animaengine_gui.png) | ![Original Tools](docs/images/original_animaengine_tools.png) |

---

## Архитектура системы

```text
OpenAnima (единый нативный Rust-бинарник — openanima-core.exe ~7.1 МБ)
 ├── UI-поток (ui::host — winit + softbuffer + egui_software_backend)
 │    ├── PixelApp (Оверлеи, Питомцы, Хаб сообщества, Инструменты, Настройки)
 │    ├── Модальные инструменты (Chroma Studio, AI Cutout, Pet Packer + Blueprints, MP4->APNG, Триггеры, PR-мастер Хаба)
 │    └── Системный трей и GDI пиксельные меню (ui::tray, ui::pixel_menu)
 │
 │   crossbeam_channel + Win32 SetEvent (0 мс UI <-> Движок)
 │   и Named Pipe `\\.\pipe\openanima-core-v1` (для внешних / --headless клиентов)
 ▼
Поток движка (HWND_MESSAGE + Win32 таймеры + Core::dispatch)
 ├── Win32 Layered Renderer (UpdateLayeredWindow + физика + Z-order watchdog)
 ├── Потоковый медиа-пайплайн (mmap APNG/GIF/WebP, Chroma Key, ресемплер, WMF MP4->APNG)
 ├── Среда питомцев (.opanim, деревья поведения, Blueprint VM)
 └── Движок триггеров экрана (GDI ScreenCapture + aHash/dHash + .npz шаблоны)
```

---

## Скачивание и сборка

Готовые сборки создаются в папке `releases/` и публикуются в [**GitHub Releases**](https://github.com/fobakic/OpenAnima/releases):

| Файл | Размер | Описание |
| :--- | :--- | :--- |
| **`OpenAnima-v0.3.0-standalone.exe`** | **~7.2 МБ** | **Рекомендуется.** Единый автономный файл `openanima-core.exe` без зависимостей. |
| **`OpenAnima-v0.3.0-portable.zip`** | **~2.9 МБ** | Сжатый портативный архив с бинарником и документацией. |
| **`SHA256SUMS.txt`** | `< 1 КБ` | Контрольные суммы SHA-256 для проверки целостности. |

### Сборка из исходников (Windows, Rust 1.80+)

```powershell
# Полная автосборка (создаёт Standalone EXE, Portable ZIP и SHA256SUMS в releases/):
.\build.ps1

# Либо напрямую через Cargo:
cargo test --manifest-path OpenAnima\OpenAnima.Core\Cargo.toml --all-features
cargo build --manifest-path OpenAnima\OpenAnima.Core\Cargo.toml --release --all-features
```

### Headless-режим для внешних / доп. приложений

Запуск только ядра без окна интерфейса для управления через канал `\\.\pipe\openanima-core-v1`:

```powershell
openanima-core.exe --headless
```

---

## Дорожная карта (Roadmap)

- [x] **Фаза 1: Базовое ядро и zero-copy рендерер**
  - [x] Рендерер Win32 `UpdateLayeredWindow` без утечек памяти + аллокатор `mimalloc`.
  - [x] Потоковое `mmap`-декодирование (`PNG`, `JPG`, `GIF`, `APNG`, `WebP`).
  - [x] Хромакей в реальном времени с пипеткой и защитой внутренних деталей.
  - [x] Локализация `RU` / `EN` и Named Pipe IPC протокол (`--headless`).
- [x] **Фаза 2: Монолит на чистом Rust, физика и инструменты**
  - [x] Полный отказ от C# `.NET` — собственный CPU 2D интерфейс на Rust с 6 темами и GDI пиксель-меню.
  - [x] Физика гравитации, бросок мышью, отскок от панели задач и глобальные Win32 хоткеи (`RegisterHotKey`).
  - [x] Конвертер WMF MP4 → APNG с хромакеем до ресайза, авто-цветом по углам и режимом AI.
  - [x] Триггеры экрана (`aHash`/`dHash`) с UI-загрузкой паков и автозапуском оверлеев.
- [x] **Фаза 3: Питомцы, Хаб сообщества и модульный AI**
  - [x] Формат питомцев `.opanim`, деревья поведения, визуальный редактор Blueprint Graph и упаковщик.
  - [x] Каталог [OpenAnima-Hub](https://github.com/fobakic/OpenAnima-Hub) + встроенный мастер сборки PR-пакетов.
  - [x] Модульный плагин AI-удаления фона (`Rembg / ONNX`, `isnet-anime` / `u2net` / `u2netp`).

---

## Лицензия

Проект распространяется под свободной лицензией **MIT**. Подробности — в файле [LICENSE](LICENSE).
