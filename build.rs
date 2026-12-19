//! Иконка программы (assets/type.png → assets/app.ico) встраивается в .exe: видна в проводнике,
//! диспетчере задач и автозагрузке.
fn main() {
    println!("cargo:rerun-if-changed=assets/app.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/app.ico");
        res.compile().expect("не удалось встроить иконку");
    }
}
