// 把程式圖示與版本資訊嵌入 Windows 執行檔
fn main() {
    println!("cargo:rerun-if-changed=assets/app.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/app.ico");
        res.set("ProductName", "AwayImageView");
        res.set("FileDescription", "AwayImageView 看圖程式");
        res.compile().expect("無法編譯 Windows 資源檔");
    }
}
