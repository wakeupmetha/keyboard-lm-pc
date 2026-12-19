# keyboard-lm-pc

Программа для Windows: дописывает слова, исправляет опечатки и раскладку прямо во время печати.
Работает на модели [keyboard-lm-ru](https://github.com/wakeupmetha/keyboard-lm-ru).

Это побочный проект для тех, чья клавиатура не поддерживает свою прошивку (VIA, закрытые прошивки)
и не может считать модель сама, как в [makes-sense/keyboard](https://huggingface.co/spaces/makes-sense/keyboard).

## Установка
Скачай архив из [релизов](../../releases/latest), распакуй в любую папку и запусти `keyboard-shell.exe`.
Модель и словарь должны лежать рядом с программой.

## Как работает
- Плашка на панели задач показывает, что ты печатаешь. Стиль подсмотрен у [FluentFlyout](https://github.com/unchihugo/FluentFlyout).
- При пробеле исправляет опечатку или дописывает слово, если модель уверена.
- `ghbdtn` → `привет`: исправляет текст, набранный не в той раскладке, и переключает раскладку.
- **Alt+Backspace** отменяет последнюю правку. Сочетание меняется в настройках.
- Плашку можно перетащить по панели задач мышью. Клик открывает настройки.
- Значок в трее: настройки, пауза, автозапуск, выход.

Набранный текст хранится только в памяти. При вводе паролей ставь паузу.

Скорость, память и качество правок для каждой модели — в [таблицах keyboard-lm-ru](https://github.com/wakeupmetha/keyboard-lm-ru#результаты).
Другую модель из релиза можно передать первым аргументом: `keyboard-shell.exe model_medium_int8.bin`.

## Сборка
```
cargo test
cargo build --release
```
Синтетический тест без клавиатуры и экрана (скорость, память, опечатки, дописывание):
```
KB_BENCH=model_small_long_int8.bin KB_BENCH_TEXT=реплики.txt cargo test --release bench -- --ignored --nocapture --test-threads=1
```
Для тестов и запуска положи `model_small_long_int8.bin` и `words.txt` из
[релиза модели](https://github.com/wakeupmetha/keyboard-lm-ru/releases/latest) в корень репозитория.
