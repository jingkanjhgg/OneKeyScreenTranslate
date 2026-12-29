# Third-party components / 第三方组件

The original [screen-translator](https://github.com/MilkteaTW1/screen-translator) is MIT licensed. This standalone repository contains the Windows Rust implementation. The Windows distribution retains the original copyright notice, application icon and a built-in OCR test image.

| Component | Origin and version | License files in the Windows release |
| --- | --- | --- |
| Application and Rust dependencies | [Cargo.lock](https://github.com/jingkanjhgg/OneKeyScreenTranslate/blob/main/Cargo.lock) | LICENSE and licenses/THIRD-PARTY.txt |
| Tesseract and Leptonica x64 | [Tesseract NuGet 5.2.0](https://www.nuget.org/packages/Tesseract/5.2.0), tesseract50.dll and leptonica-1.82.0.dll | licenses/Tesseract-Apache-2.0.txt and licenses/leptonica-LICENSE.txt |
| OCR language data | [tessdata_fast 4.1.0](https://github.com/tesseract-ocr/tessdata_fast/tree/4.1.0), chi_sim, deu, eng, fra, jpn, kor, spa, script/Latin | tessdata/LICENSE |
| English line recognition | [PaddleOCR en_PP-OCRv5_mobile_rec](https://huggingface.co/PaddlePaddle/en_PP-OCRv5_mobile_rec_onnx), inference.onnx, inference.yml and derived alphabet.txt | paddle/PaddleOCR-LICENSE.txt and paddle/NOTICE.txt |
| ONNX Runtime | [Microsoft.ML.OnnxRuntime 1.22.1](https://www.nuget.org/packages/Microsoft.ML.OnnxRuntime/1.22.1) | paddle/LICENSE and paddle/ThirdPartyNotices.txt |
| Compact inference | [ash 0.38.0](https://crates.io/crates/ash/0.38.0) and the system Vulkan driver | [ash MIT license](licenses/ash-0.38.0-MIT.txt) |
| Optional Compact weights | [Tencent Hy-MT2 1.25-bit](https://huggingface.co/tencent/Hy-MT2-1.8B-1.25Bit-GGUF) | [Tencent license and notices](licenses/Hy-MT2-1.25-LICENSE.txt) |
| Local inference | [llama.cpp b12503](https://github.com/ggml-org/llama.cpp/releases/tag/b12503), Windows x64 CPU and Vulkan | models/hunyuan-engine/llama.cpp-LICENSE.txt and LICENSE-LLVM-OpenMP |
| Optional translation weights | [Tencent Hy-MT2](https://huggingface.co/tencent/Hy-MT2-1.8B-GGUF) and [Hy-MT3](https://huggingface.co/tencent/Hy-MT3-1.8B-GGUF), Q4_K_M | models/hunyuan-engine/Notice.txt and both Tencent license files |

The translation weights are downloaded separately. The model installer pins the upstream revisions and [SHA-256 values](models.md). The model licenses are Apache-2.0. The application license does not change the terms of third-party components or the services you connect.

If you redistribute a build, retain the required notices for all components you ship. If you change a dependency, update the corresponding notices.
