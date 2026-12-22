use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=../percentage-calc-android/assets/index.html");
    println!("cargo:rerun-if-changed=../percentage-calc-android/assets/calc_core.wasm");
    println!("cargo:rerun-if-changed=../percentage-calc-windows/app.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winres::WindowsResource::new();
        let ico_path = Path::new("../percentage-calc-windows/app.ico");
        if ico_path.exists() {
            res.set_icon("../percentage-calc-windows/app.ico");
        }
        res.set("ProductName", "Calculation Percentage");
        res.set("FileDescription", "Calculation Percentage (U-Lang WASM)");
        res.set("OriginalFilename", "CalculationPercentage-WebView2.exe");
        res.set("InternalName", "CalculationPercentage-WebView2");
        if let Err(err) = res.compile() {
            panic!("Failed to compile Windows resources: {err}");
        }
    }
}
