# Build and contribute / 构建和参与开发

## Windows x64

Install stable Rust for Windows x64. For the MSVC toolchain, install the C++ build tools and Windows SDK. The checked-in Cargo.lock pins crate versions. This is a native Win32 desktop app. Only Windows is supported.

From the repository root, run the following in PowerShell.

~~~powershell
cargo fmt --check
cargo test --release --locked
cargo build --release --locked
~~~

The executable needs the native libraries and data listed in [third-party components](docs/third-party.md) beside it. The simplest way to get them is to extract the [compatible 2.3.2 Windows runtime](https://github.com/jingkanjhgg/OneKeyScreenTranslate/releases/tag/v2.3.2). The build script uses the extracted directory for resources only. It compiles your executable and copies the runtime files into a new directory. It refuses to overwrite an existing output directory. Use a clean release directory with the bundled Compact model. The script verifies its SHA-256 and copies only that model from the model directory.

~~~powershell
.\scripts\Build.ps1 -Runtime 'D:\apps\QiyuanTranslate' -Output 'D:\apps\screen-dev'
~~~

The interface reads its version from Cargo. When packaging with `-Runtime`, the script also writes Windows file and product version properties to the output copy using `scripts/Set-Version.ps1`. The Cargo build output and the supplied runtime remain untouched.

For the offline smoke test, use a compatible NVIDIA GPU and a new log filename each time.

~~~powershell
.\scripts\Download-Compact.cmd --verify-only 'D:\apps\screen-dev'
$p = Start-Process 'D:\apps\screen-dev\启元翻译.exe' -ArgumentList '--self-test','D:\apps\screen-dev\check.txt' -Wait -PassThru
$p.ExitCode
~~~

The self-test runs local OCR and translates built-in samples. Exit code 0 means it passed. The `--preview` switch takes an existing empty output directory and checks the app against its built-in sample. Neither check needs a cloud key.

## Compact runtime

The Windows archive contains the Tencent Compact checkpoint. To restore a missing file, run `Download-Compact.cmd` in the extracted runtime. The local worker checks the file and GPU capabilities before inference. The Compact shaders are in `src/compact/shaders`. Normal builds use the bundled SPIR-V. To verify those files with the Windows x64 release of [glslang 16.7.0](https://github.com/KhronosGroup/glslang/releases/tag/16.7.0), run the following command. Omit `-Check` and `-Output` to regenerate the bundled binaries after a shader edit.

~~~powershell
.\scripts\Build-Shaders.ps1 -Compiler 'D:\tools\glslang.exe' -Check -Output 'D:\apps\check-shaders'
~~~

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
