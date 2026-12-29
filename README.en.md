# Qiyuan Translate · 启元翻译

Read foreign-language web pages in Simplified Chinese. This Windows app places translated text over the original text, checks for changes while scrolling, and lets you switch back to the source. The user interface is in Chinese.

**[Download Windows x64 (v2.3.0)](https://github.com/jingkanjhgg/OneKeyScreenTranslate/releases/download/v2.3.0/QiyuanTranslate-2.3.0-windows-x64.zip)** · [Releases and checksums](https://github.com/jingkanjhgg/OneKeyScreenTranslate/releases) · [中文](README.md) · [Build from source](CONTRIBUTING.md)

> **Upgrading**  Exit the old app from its tray menu. Keep your existing model files in `models/hunyuan-engine/`. Start `启元翻译.exe` to reuse your settings. See the [changelog](CHANGELOG.md).

![Home screen with a Start button and scope controls](docs/home.png)

## Quick start

1. Extract the entire Windows archive to a writable folder on Windows 10 version 2004 or later. Keep all files together.
2. Choose one local model. For a compatible NVIDIA GPU, run `Download-Compact.cmd` to try Compact (462 MB). Otherwise run `Download-MT2.cmd` for the standard model (1.13 GB). Each script verifies the download. See [model files and checksums](docs/models.md) for manual installation. Users of an API can skip the model download.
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

Compact uses the Tencent Hy-MT2 1.25-bit checkpoint and a local Vulkan worker. With only the Compact file installed, the default profile selects it automatically. When both MT2 files are present, choose **本机轻量** in Settings. Compact requires a compatible NVIDIA Vulkan driver. If the GPU check fails, install and select standard MT2. Compact has no CPU fallback.

## Reading English and Japanese

Frequent English controls, counters and progress messages can be translated immediately. Nearby labels help resolve short words. Your glossary takes priority. Select Japanese explicitly when automatic detection skips kanji-only labels. Check small prices and key combinations against the source.

In the manual editor, the built-in model can load locally while you type. Translation starts when you click Translate. An unused preload is released after an idle period. The first request may still take longer. Rapid scrolling and partially obscured text may cause missed lines.

## Bring your own model

Open **设置** (Settings). Choose MT2, MT3, a compatible translation GGUF filename, or an OpenAI-compatible Chat Completions endpoint. For MT3, run `Download-MT3.cmd` first. A custom service accepts a base URL such as `http://127.0.0.1:8080/v1` or a full chat endpoint, a model ID and an optional token. Choose the general chat profile for structured JSON output or the translation profile for plain translated text. Use **测试连接** (Test connection), then **保存** (Save).

Local translation works offline once the model is installed. A configured external service receives text and matching glossary entries and may charge for usage. Do not translate passwords or sensitive pages. Stop before entering payment details. Existing installations reuse saved settings. Check numbers and terms against the original.

The app prefers Windows accessibility text and falls back to local OCR. Fast scrolling, small type, moving images and sticky headers can cause gaps or misalignment. The Windows executable is unsigned. Check its release archive hash before use.

## License

This independent Windows Rust rewrite builds on [screen-translator](https://github.com/MilkteaTW1/screen-translator). Source is available under the [MIT License](LICENSE). Keep the copyright notice and license when redistributing copies or substantial portions. Third-party runtimes, OCR data and models retain [their own licenses](docs/third-party.md).
