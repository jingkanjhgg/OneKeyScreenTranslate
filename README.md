# 一键屏译 · OneKeyScreenTranslate

把电脑屏幕上的外文翻成简体中文，显示在原文所在的位置。适合看新闻、逛国外商店、读外文教程。滚动网页后停一下，程序会继续翻译新内容。

**[下载 Windows 版](https://github.com/jingkanjhgg/OneKeyScreenTranslate/releases/download/v2.2.0/OneKeyScreenTranslate-2.2.0-windows-x64.zip)**　·　[所有版本和校验值](https://github.com/jingkanjhgg/OneKeyScreenTranslate/releases)　·　[English](README.en.md)　·　[模型与接口](docs/models.md)　·　[参与开发](CONTRIBUTING.md)

![一键屏译主界面，左侧选择翻译范围，中间是开始翻译按钮](docs/home.png)

## 第一次用

需要 Windows 10 2004 或更新的 64 位 Windows。请下载上面的 Windows 压缩包，解压到一个你能写入的文件夹。保留里面的所有文件。

1. **下载一次模型。** 双击 `Download-MT2.cmd`，等它显示成功。大约下载 1.13 GB。以后可以断网使用，不用注册，也不用填密钥。
2. **打开外文网页。** 双击 `OneKeyScreenTranslate.exe`，点 **开始翻译**。
3. **看完点右下角的“停止翻译”。** 想核对内容，点“看原文”。中文太长，点“看全文”。

如果下载脚本无法运行，请手动下载 [混元 MT2 文件](https://huggingface.co/tencent/Hy-MT2-1.8B-GGUF/resolve/a0c709d9fac510f2c807aa3af52872340dc37a4a/Hy-MT2-1.8B-Q4_K_M.gguf)，放到解压目录的 `models\hunyuan-engine` 里，保留原文件名。也可以使用 [混元 MT3](https://huggingface.co/tencent/Hy-MT3-1.8B-GGUF/resolve/02969629feae5b30a9c084179517a5de188f8862/Hy-MT3-1.8B-Q4_K_M.gguf)，下载后在设置里选“混元 3”。**两款选一款就够了。** 使用自己的服务时可以跳过模型下载。

## 只翻需要的地方

从 2.2.1 开始，点主页右下角的 **改快捷键**，点要改的按键，按下新键，再点 **保存**。在主页按 Ctrl + K 也能打开这个设置。单个字母或符号设为快捷键后，打字时按它也会触发翻译。

点主页的 **×** 后，程序在右下角待机。按快捷键可以开始和停止翻译。双击桌面图标或点托盘图标可回到主页，此时会停止正在进行的屏幕翻译。要彻底关闭，请点左下角的 **退出**。窗口较窄时，请点 **更多 → 退出一键屏译**。

| 你想做什么 | 操作 | 默认快捷键 |
| --- | --- | --- |
| 开始或停止 | 点主页按钮或右下角的停止按钮 | Ctrl + Alt + T |
| 翻一小块 | 点“只翻一块”，用鼠标框选 | Ctrl + Alt + R |
| 只翻浏览器 | 点“只翻一个窗口”，切到浏览器 | Ctrl + Alt + W |
| 核对英文 | 点“看原文” | Ctrl + Alt + H |
| 打开长文 | 点“看全文” | Ctrl + Alt + L |

源语言可自动识别，也可以选英语、日语、韩语、德语、法语或西班牙语。输出为简体中文。浏览器已经翻译过时，请先在浏览器中显示原文。

## 模型由你选

| 方式 | 用法 |
| --- | --- |
| 本机混元 | 默认 MT2。也可运行 `Download-MT3.cmd` 后在设置中改选 MT3 |
| 自选本机模型 | 把兼容的 GGUF 翻译模型放进模型目录，在设置里填文件名 |
| 自定义接口 | 填服务地址、模型名和可选的密钥。可连接本机服务或支持 Chat Completions 的远程服务 |

[查看配置示例、接口格式和模型校验值](docs/models.md)

## 识别、隐私和局限

- 优先读取浏览器提供的可见文字和位置。读不到时，用本机 OCR 从画面识字。程序尝试跳过输入框，但图像识别无法保证排除所有敏感内容。
- 默认在本机处理。自定义接口会收到待译文字及匹配的术语，服务商可能收费。程序不会把屏幕截图作为接口请求发送。旧用户会沿用已保存的设置。
- **登录、付款或查看隐私信息前，请先停止翻译。** 购物金额、退货条件、日期和重要参数请核对原文。
- 快速滚动时可能短暂出现英文。图片、小字、悬浮菜单、动态视频和受保护窗口可能漏译或错位。代码、文件名和单独的价格可能有意保留。
- Windows 包没有数字签名。请从本项目的发布页下载，并核对 SHA-256。

## 项目与许可

项目使用 Rust 和 Windows 原生界面。查看[构建说明和代码结构](CONTRIBUTING.md)、[安全反馈方式](SECURITY.md)及[更新记录](CHANGELOG.md)。

本项目是基于 [screen-translator](https://github.com/MilkteaTW1/screen-translator) 的独立 Windows Rust 重写版。源代码按 [MIT 许可](LICENSE) 发布，允许使用、修改、商用和再发布。分发代码或其实质部分时请保留版权声明和许可文本。模型、识字数据和第三方程序各有自己的许可，详见[第三方说明](docs/third-party.md)。
