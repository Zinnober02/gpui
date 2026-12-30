# ohos_hello

gpui 跑在 HarmonyOS 上的最小示例：`src/gpui_hello.rs` 是 cdylib `libgpui_hello.so` 的根，
`ohos-app.toml` 是应用元数据，`ohos/resources` 是图标与字符串。

## 填签名

`ohos-app.toml` 的 `[signing]`：

- `signer`：`hap-signer` 的可执行文件，相对路径按 `ohos-app.toml` 所在目录解析。
- `[signing.configs.default]`：三份签名物料的路径（`.p12`、`.cer`、`.p7b`，由 DevEco Studio 或
  `devecocli signature generate` 生成）、`key_alias` 与两个口令。口令填 `devecocli` 加密后的
  字符串，解密要 `.p12` 同级的 `material` 目录。
- `config = "default"` 选中这份配置，命令行 `--signing NAME` 换一份。

## 生成工程

在 gpui 仓根执行，生成的工程在 `target/ohos-hello`：

```sh
cargo build -p gpui_hello --target aarch64-unknown-linux-ohos --profile release
clt=${COMMAND_LINE_TOOL_PATH:-/data/service/hnp/hmos-clt.org/hmos-clt_1.0.0}
"$clt/sdk/default/openharmony/native/llvm/bin/clang" --target=aarch64-linux-ohos \
  -shared -fPIC -O2 -o target/liburing_shim.so crates/gpui_ohos/native/uring_shim.c -ldl
cargo run --manifest-path crates/gpui_ohos_shell/Cargo.toml -- generate \
  --metadata examples/ohos_hello/ohos-app.toml \
  --out target/ohos-hello \
  --cdylib target/aarch64-unknown-linux-ohos/release/libgpui_hello.so \
  --shim target/liburing_shim.so
```

`--cdylib` 与 `--shim` 的名字是模板与运行时按固定名字找的，`libgpui_hello.so` 与
`liburing_shim.so` 必须对得上。`--shim` 可以省：`liburing_shim.so` 缺失时 gpui_ohos 记一行
日志，应用照常启动。示例没有随包二进制，`--binaries` 不用给，默认的 `ohos/binaries` 不存在也
不算错。

## 打 HAP

```sh
cd target/ohos-hello && devecocli build
```

产物是 `entry/build/default/outputs/default/entry-default-signed.hap`。
