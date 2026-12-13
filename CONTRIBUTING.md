# Build and contribute / 构建和参与开发

## Windows x64

Install stable Rust for Windows x64. For the MSVC toolchain, install the C++ build tools and Windows SDK. The checked-in Cargo.lock pins crate versions. This is a native Win32 desktop app. Only Windows is supported.

From the repository root, run the following in PowerShell.

~~~powershell
cargo fmt --check
cargo test --release --locked
cargo build --release --locked
~~~

The executable needs the native libraries and data listed in [third-party components](docs/third-party.md) beside it. The simplest way to get them is to extract the [matching Windows release](https://github.com/jingkanjhgg/OneKeyScreenTranslate/releases/tag/v2.2.0). The build script uses the extracted directory for resources only. It compiles your executable and copies the runtime files into a new directory. It refuses to overwrite an existing output directory. Use a fresh release directory without model files to avoid copying large weights.

~~~powershell
.\scripts\Build.ps1 -Runtime 'D:\apps\OneKeyScreenTranslate' -Output 'D:\apps\screen-dev'
~~~

For the offline smoke test, install the default MT2 model in the new output directory. Use a new log filename each time.

~~~powershell
.\scripts\Get-Model.ps1 -Version 2 -Root 'D:\apps\screen-dev'
$p = Start-Process 'D:\apps\screen-dev\OneKeyScreenTranslate.exe' -ArgumentList '--self-test','D:\apps\screen-dev\check.txt' -Wait -PassThru
$p.ExitCode
~~~

The self-test runs local OCR and translates built-in samples. Exit code 0 means it passed. The `--preview` switch takes an existing empty output directory and checks the app against its built-in sample. Neither check needs a cloud key.

## Code map

| Module | Responsibility |
| --- | --- |
| src/ui.rs, src/paint.rs | Native windows, scope, hotkeys, overlay placement and controls |
| src/web.rs | Visible browser text ranges, masks and position checks |
| src/capture.rs, src/vision.rs, src/paddle.rs | Screen capture, motion tracking and OCR |
| src/engine.rs, src/config.rs | Local model process, HTTP client and settings |
| src/translate.rs, src/pipeline.rs, src/cache.rs | Translation profiles, validation, cancellation and result reuse |

## Changes

欢迎用中文或英文提 issue 和 pull request。请说明 Windows 版本、显示缩放、语言、翻译方式和复现步骤。附上不含个人信息的短例句、期望结果和实际结果。修改取字、缓存或翻译规则时，请加回归测试。不要提交真实密钥、聊天记录、浏览历史、模型权重或编译目录。

Please use synthetic examples. Keep offline translation local and opt in explicitly to external services. Include a regression test for behavior changes. Contributions are accepted under the repository's MIT license.
