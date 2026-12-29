#![windows_subsystem = "windows"]
mod cache;
mod capture;
mod compact;
mod config;
mod engine;
mod hotkeys;
mod paddle;
mod paint;
mod pipeline;
mod terminal;
mod translate;
mod ui;
mod vision;
mod web;
const APP_NAME: &str = "启元翻译";
type Result<T> = std::result::Result<T, String>;
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
use std::{path::Path, sync::atomic::AtomicU64, time::Instant};
fn check(root: &Path, log: &mut String) -> Result<()> {
    let now = Instant::now();
    let sample = vision::Frame::png(&root.join("sample.png"))?;
    let mut ocr = vision::Reader::new(root, 0)?;
    let lines = ocr.read(&sample)?;
    *log += &format!("OCR {:?}: {} groups\n", now.elapsed(), lines.len());
    for l in lines.iter().take(6) {
        *log += &format!("{} {:?}\n", l.text, l.rect)
    }
    let first = lines
        .iter()
        .find(|l| l.text.len() > 12 && l.text.is_ascii())
        .ok_or("未识别到英文")?;
    drop(ocr);
    let gen = AtomicU64::new(0);
    let engine = engine::Engine::launch(root, &gen, 0)?;
    *log += &format!("local ready {:?}\n", now.elapsed());
    let batch = vec![
        "Start machining the part.".to_string(),
        "Set minimum to 5 mm and maximum to 10 mm.".into(),
        "Le remboursement peut prendre jusqu'à 7 jours ouvrés.".into(),
        first.text.clone(),
    ];
    let replies = translate::batch(&engine.server, &config::Config::default(), &batch)?;
    for s in &batch {
        *log += &format!(
            "{} → {}\n",
            s,
            replies.get(s).map(String::as_str).unwrap_or("缺失")
        )
    }
    if replies.len() != 4 {
        return Err("部分译文未通过检查".into());
    }
    *log += &format!("PASS {:?}\n", now.elapsed());
    Ok(())
}
fn main() {
    if compact::engine_mode() {
        return;
    }
    let root = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .to_owned();
    let args: Vec<_> = std::env::args_os().collect();
    #[cfg(debug_assertions)]
    let root = if args.get(1).is_some_and(|x| x == "--dev") && args.len() > 2 {
        std::path::PathBuf::from(&args[2])
    } else {
        root
    };
    std::env::set_current_dir(&root).unwrap();
    std::env::set_var("OMP_THREAD_LIMIT", "2");
    #[cfg(debug_assertions)]
    if let Some(i) = args.iter().position(|x| x == "--evaluate") {
        let samples = Path::new(&args[i + 1]);
        let folder = Path::new(&args[i + 2]);
        let mut r = vision::Reader::new(&root, 0).unwrap();
        let mut results = vec![];
        for entry in std::fs::read_dir(samples).unwrap().flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "png") {
                let frame = vision::Frame::png(&path).unwrap();
                let t = Instant::now();
                let lines = r.read_raw(&frame).unwrap();
                let read = lines
                    .iter()
                    .map(|l| {
                        let (x, y, w, h) = l.rect;
                        serde_json::json!({"x":x,"y":y,"w":w,"h":h,"text":l.text})
                    })
                    .collect::<Vec<_>>();
                results.push(serde_json::json!({"name":path.file_stem().unwrap().to_string_lossy(),"ms":t.elapsed().as_millis(),"read":read}));
            }
        }
        std::fs::write(
            folder.join("read.json"),
            serde_json::to_vec(&results).unwrap(),
        )
        .unwrap();
        return;
    }
    if let Some(i) = args.iter().position(|x| x == "--self-test") {
        let mut log = String::new();
        let result = check(&root, &mut log);
        if let Err(e) = &result {
            log += e;
        }
        if let Some(f) = args.get(i + 1) {
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(f)
            {
                use std::io::Write;
                let _ = file.write_all(log.as_bytes());
            }
        }
        std::process::exit(if result.is_ok() { 0 } else { 1 });
    }
    let preview = args
        .iter()
        .position(|x| x == "--preview")
        .and_then(|i| args.get(i + 1))
        .map(Path::new);
    if let Err(reason) = unsafe { ui::run(&root, preview) } {
        if let Some(folder) = preview {
            // The GUI subsystem has no console. Keep offline preview errors
            // visible to the caller without replacing any existing file.
            if let Ok(mut log) = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(folder.join("preview-error.txt"))
            {
                use std::io::Write;
                let _ = log.write_all(reason.as_bytes());
            }
        } else {
            use windows_sys::Win32::UI::WindowsAndMessaging::*;
            unsafe {
                MessageBoxW(
                    std::ptr::null_mut(),
                    wide(&reason).as_ptr(),
                    wide(APP_NAME).as_ptr(),
                    MB_ICONERROR | MB_OK,
                );
            }
        }
        std::process::exit(2)
    }
}
