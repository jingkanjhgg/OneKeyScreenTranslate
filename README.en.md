# Qiyuan Translate · 启元翻译

Read foreign-language web pages in Simplified Chinese. This Windows app places translated text over the original text, checks for changes while scrolling, and lets you switch back to the source. The user interface is in Chinese.

**[Download Windows x64 (v2.2.5)](https://github.com/jingkanjhgg/OneKeyScreenTranslate/releases/download/v2.2.5/QiyuanTranslate-2.2.5-windows-x64.zip)** · [Releases and checksums](https://github.com/jingkanjhgg/OneKeyScreenTranslate/releases) · [中文](README.md) · [Build from source](CONTRIBUTING.md)

> **Upgrading**  Exit the old app from its tray menu. Keep your existing model files in `models/hunyuan-engine/`. Start `启元翻译.exe` to reuse your settings. See the [changelog](CHANGELOG.md).

![Home screen with a Start button and scope controls](docs/home.png)

## Quick start

1. Extract the entire Windows archive to a writable folder on Windows 10 version 2004 or later. Keep all files together.
2. Run `Download-MT2.cmd` once to download and verify the default local model from Tencent on Hugging Face. This requires about 1.13 GB. Alternatively, download [MT2](https://huggingface.co/tencent/Hy-MT2-1.8B-GGUF/resolve/a0c709d9fac510f2c807aa3af52872340dc37a4a/Hy-MT2-1.8B-Q4_K_M.gguf) manually into `models/hunyuan-engine/` and keep the original filename. Remote or self-hosted API users can skip this step.
3. Open a page in its original language. Run `启元翻译.exe` and click **开始翻译** (Start). Scroll and pause briefly. Click **停止翻译** (Stop) on the control bar when done.

In 2.2.3 and later, turn on **远程显示** (Remote display) to see translations on a remote desktop. The app remembers this setting. Screen recordings and screen sharing can also show the translations and the **看全文** (Full text) window. Starting with 2.2.4, the app filters the overlay only from its own OCR input. Remote viewers can still see the translation during each scan. If Windows cannot filter the overlay, turn off Remote display or use **只翻一块** (Region). This setting does not change the translation service.

Starting with 2.2.1, click **改快捷键** or press Ctrl + K on the home screen to change a shortcut. Select the current key, press a new key and click **保存**. A single global key also triggers while you type.

Closing the home screen keeps shortcuts active in the notification area. Open the app again to stop screen translation and return to the home screen. Click **退出** to quit, or use **更多 → 退出启元翻译** in compact mode.

| Shortcut | Action |
| --- | --- |
| Ctrl + Alt + T | Start or stop translation |
| Ctrl + Alt + R | Select a region |
| Ctrl + Alt + W | Translate one window |
| Ctrl + Alt + H | Toggle the original text |
| Ctrl + Alt + L | Read the full translation |

In **设置 → 外文种类** (Settings → Source language), select automatic detection or choose English, Japanese, Korean, German, French or Spanish. The output is Simplified Chinese.

## Bring your own model

Open **设置** (Settings). Choose MT2, MT3, a compatible translation GGUF filename, or an OpenAI-compatible Chat Completions endpoint. For MT3, run `Download-MT3.cmd` first. A custom service accepts a base URL such as `http://127.0.0.1:8080/v1` or a full chat endpoint, a model ID and an optional token. Choose the general chat profile for structured JSON output or the translation profile for plain translated text. Use **测试连接** (Test connection), then **保存** (Save).

Local translation works offline once the model is installed. A configured external service receives text and matching glossary entries and may charge for usage. Do not translate passwords or sensitive pages. Stop before entering payment details. Existing installations reuse saved settings. Check numbers and terms against the original.

The app prefers Windows accessibility text and falls back to local OCR. Fast scrolling, small type, moving images and sticky headers can cause gaps or misalignment. The Windows executable is unsigned. Check its release archive hash before use.

## License

This independent Windows Rust rewrite builds on [screen-translator](https://github.com/MilkteaTW1/screen-translator). Source is available under the [MIT License](LICENSE). Keep the copyright notice and license when redistributing copies or substantial portions. Third-party runtimes, OCR data and models retain [their own licenses](docs/third-party.md).
