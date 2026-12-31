# Qiyuan Translate · 启元翻译

Read foreign-language web pages in Simplified Chinese. This Windows app places translated text over the original text, checks for changes while scrolling, and lets you switch back to the source. The user interface is in Chinese.

**[Download stable for Windows x64 (v2.3.1)](https://github.com/jingkanjhgg/OneKeyScreenTranslate/releases/download/v2.3.1/QiyuanTranslate-2.3.1-windows-x64.zip)** · [Releases and checksums](https://github.com/jingkanjhgg/OneKeyScreenTranslate/releases) · [中文](README.md) · [Build from source](CONTRIBUTING.md)

This checkout and its local Windows package are the **2.3.2 development preview**. The download above points to stable 2.3.1. The preview still bundles a single 462 MB Compact translation model. See the [changelog](CHANGELOG.md).

> **Upgrading**  Exit the previous app from its tray menu. Extract the new archive into an empty folder to avoid leftover download scripts. Older built-in profiles switch to Compact automatically. Custom service and GGUF settings are preserved. If you use your own GGUF, copy that file to the new model directory. See the [changelog](CHANGELOG.md).

![Home screen with a Start button and scope controls](docs/home.png)

## Quick start

1. Extract the entire Windows archive to a writable folder on Windows 10 version 2004 or later. Keep all files together.
2. The archive includes the 462 MB Compact model. On a compatible NVIDIA GPU you can translate offline immediately. See [GPU requirements and model checksum](docs/models.md).
3. Open a page in its original language. Run `启元翻译.exe` and click **开始翻译** (Start). Scroll and pause briefly. Click **停止翻译** (Stop) on the control bar when done.

Turn on **远程显示** (Remote display) to see translations on a remote desktop. The app remembers this setting. Screen recordings and screen sharing can also show the translations and the **看全文** (Full text) window. The app filters the overlay only from its own OCR input. Remote viewers can still see the translation during each scan. If Windows cannot filter the overlay, turn off Remote display or use **只翻一块** (Region). This setting does not change the translation service.

Click **改快捷键** or press Ctrl + K on the home screen to change a shortcut. Select the current key, press a new key and click **保存**. A single global key also triggers while you type.

Closing the home screen keeps shortcuts active in the notification area. Open the app again to stop screen translation and return to the home screen. Click **退出** to quit, or use **更多 → 退出启元翻译** in compact mode.

| Shortcut | Action |
| --- | --- |
| Ctrl + Alt + T | Start or stop translation |
| Ctrl + Alt + R | Select a region |
| Ctrl + Alt + W | Translate one window |
| Ctrl + Alt + H | Toggle the original text |
| Ctrl + Alt + L | Read the full translation |

In **设置 → 外文种类** (Settings → Source language), select automatic detection or choose English, Japanese, Korean, German, French or Spanish. The output is Simplified Chinese.

Compact uses Tencent’s Hy-MT2 1.25-bit checkpoint and a local Vulkan worker. It requires a compatible NVIDIA GPU and driver. There is no automatic CPU or cloud fallback. You can configure your own GGUF or service on other devices. Run `Download-Compact.cmd` to restore a missing model.

## Reading English and Japanese

Frequent English controls, counters and progress messages can be translated immediately. Nearby labels help resolve short words. Your glossary takes priority. Select Japanese explicitly when automatic detection skips kanji-only labels. Check small prices and key combinations against the source.

In the manual editor, the built-in model can load locally while you type. Translation starts when you click Translate. An unused preload is released after an idle period. The first request may still take longer. Rapid scrolling and partially obscured text may cause missed lines.

## Bring your own model

Open **设置** (Settings). Choose a custom GGUF file or an OpenAI-compatible Chat Completions endpoint. A custom service accepts a base URL such as `http://127.0.0.1:8080/v1` or a full chat endpoint, a model ID and an optional token. Choose the general chat profile for structured JSON output or the translation profile for plain translated text. Use **测试连接** (Test connection), then **保存** (Save).

Compact processes text locally. A configured external service receives text and matching glossary entries and may charge for usage. Do not translate passwords or sensitive pages. Stop before entering payment details. Existing installations reuse saved settings. Check numbers and terms against the original.

The app prefers Windows accessibility text and falls back to local OCR. Fast scrolling, small type, moving images and sticky headers can cause gaps or misalignment. The Windows executable is unsigned. Check its release archive hash before use.

## License

This independent Windows Rust rewrite builds on [screen-translator](https://github.com/MilkteaTW1/screen-translator). Source is available under the [MIT License](LICENSE). Keep the copyright notice and license when redistributing copies or substantial portions. Third-party runtimes, OCR data and models retain [their own licenses](docs/third-party.md).
