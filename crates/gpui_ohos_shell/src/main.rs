fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(gpui_ohos_shell::run(&args));
}
