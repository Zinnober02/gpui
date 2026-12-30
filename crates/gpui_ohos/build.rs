fn main() {
    for (source, output) in [
        ("src/ohos/shaders.wgsl", "glyph.spv"),
        ("src/ohos/quad.wgsl", "quad.spv"),
        ("src/ohos/shadow.wgsl", "shadow.spv"),
        ("src/ohos/path.wgsl", "path.spv"),
        ("src/ohos/sprite.wgsl", "sprite.spv"),
    ] {
        println!("cargo:rerun-if-changed={source}");
        let source = std::fs::read_to_string(source).expect("read shader");
        let module = naga::front::wgsl::parse_str(&source).expect("parse wgsl");
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("validate wgsl");
        let words =
            naga::back::spv::write_vec(&module, &info, &naga::back::spv::Options::default(), None)
                .expect("emit spirv");
        let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR");
        std::fs::write(format!("{out_dir}/{output}"), bytes).expect("write spirv");
    }

    napi_build_ohos::setup();

    // OHOS 的 musl libc 与 libgcc 少几个依赖图里引用到的符号：robust mutex 的两个入口
    // （rustix 会引用）与展开器登记帧信息的三个入口。启动路径不会调用它们，但加载器会
    // 急切解析重定位，所以 cdylib 必须自己定义才能装载。
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("ohos") {
        cc::Build::new()
            .file("native/musl_stubs.c")
            .compile("ohos_musl_stubs");
        for library in [
            "ace_ndk.z",
            "hilog_ndk.z",
            "native_window",
            "native_vsync",
            "native_window_manager",
            "native_display_manager",
            "ohfileshare",
            "ohfileuri",
            "ohinput",
            "ohcommonevent",
            "udmf",
            "pixelmap",
            "native_drawing",
        ] {
            println!("cargo:rustc-link-lib=dylib={library}");
        }
    }
    println!("cargo:rerun-if-changed=native/musl_stubs.c");
}
