#!/bin/bash
set -euo pipefail

cd "$(dirname "$0")/.."
project_root="$PWD"
export PATH="${PATH}:$HOME/.cargo/bin"
mkdir -p target
log="$PWD/target/silero-verification.log"
# Start a fresh log so previous test results cannot satisfy today's checks.
: > "$log"

fetch_locked() {
    cargo fetch --manifest-path "$project_root/Cargo.toml" --locked --target "$host" 2>&1 | tee -a "$log"
}

host=$(rustc -vV | sed -n 's/^host: //p')
echo "使用当前 Cargo 配置获取 $host 的锁定依赖。"
if ! fetch_locked; then
    echo "当前软件源获取失败，使用独立缓存重试 crates.io。"
    # Cargo also reads config.toml in every ancestor of the working directory.
    # From / the checkout under ~/ no longer inherits ~/.cargo/config.toml.
    if command -v rustup >/dev/null 2>&1; then
        RUSTUP_TOOLCHAIN=$(rustup show active-toolchain | awk '{ print $1 }')
        export RUSTUP_TOOLCHAIN
    fi
    export CARGO_HOME="$project_root/target/silero-cargo-home"
    mkdir -p "$CARGO_HOME"
    cd /
    if ! fetch_locked; then
        echo "两个软件源均未能获取依赖，请查看上面的具体错误。"
        exit 1
    fi
    echo "官方源缓存位于 ${CARGO_HOME}，再次运行脚本可复用。"
fi

echo "编译并运行 Silero 的音频和听写引擎测试。"
cargo test --manifest-path "$project_root/Cargo.toml" --locked --color never -p smartvoice-audio -p smartvoice-core --lib silero -- --format pretty 2>&1 | tee -a "$log"
for test_name in \
    silero::tests::silero_ignores_digital_silence_and_white_noise \
    silero::tests::silero_detects_real_speech_in_fixture_wav \
    silero::tests::active_vad_auto_selects_silero_and_energy_selects_energy \
    tests::silero_vad_config_detects_real_speech_fixture_in_core
do
    if ! grep -Fxq "test $test_name ... ok" "$log"; then
        echo "未确认测试通过：$test_name"
        exit 1
    fi
done

echo "Silero 验证通过。SmartVoice 已用真实 Silero 识别仓库 WAV 中的人声。"
echo "日志：$log"
