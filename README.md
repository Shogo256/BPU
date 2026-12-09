# BPU

```
·─·─·─▶┤ BPU ├▶─·
       └─────┘
```

**BOUNDED PROCESSING UNIT** — 有界状態ストリーム処理（BSS）の計算モデルと、その実行ユニット。

総入力データ量が増えても、処理に必要な常駐メモリが増えない計算の形式を定義し、それを型とハードウェア構造によって強制する。

```
M = D / N + R      D: 総入力データ量  N: バルク分割数  R: 常駐状態（コンパイル時定数）
```

## 構成

| パス | 内容 |
|---|---|
| [spec/bss.md](spec/bss.md) | 計算モデルの定義 |
| [spec/bpu.md](spec/bpu.md) | ユニット仕様（メモリモデル、演算セット、不変条件、検証、ロードマップ） |
| [spec/open.md](spec/open.md) | 未決定項目と実測ログ |
| `rho/` | ρ サブセットの定義と、BSS のソース |
| `src/` | 局所的な Rust（CLI、入力アダプタ） |
| `rtl/` | Bluespec |
| `proof/` | SPARK / SMT |
| `tests/` | Python（プロパティテスト、合成レポート検証） |
| `bench/` | ワークロード 4 本（OPEN-1〜5 の実測対象） |

## 開発環境

```bash
nix develop        # または nix-shell
```

ρ（[Rho_Lang](https://github.com/Shogo256/Rho_Lang)）は別リポジトリの成果物として扱う。

## 使い方

```bash
cargo build --release
./target/release/bpu list
./target/release/bpu run zscreen data.txt --bulk 4096 > passed.txt
cargo test
```

M 側を ρ カーネルで動かすには `rho` フィーチャを付ける。`rhoc` は `$RHOC` か PATH から取る。

```bash
RHOC=/path/to/rhoc cargo build --release --features rho
RHOC=/path/to/rhoc cargo test --features rho
```

## 現在の段階

F-0 完了。F-1 進行中: Rust の BSS 核（`Bss` トレイト、エポック境界で View を凍結し Q のチェーンを固定する `Engine::step`、INV-1 のコンパイル時アサート）、バルク駆動、CLI、最初のワークロード `zscreen`。M 側の ρ カーネル（`rho/zscreen.rho`）と、Rust の参照実装との差動テスト。

## ライセンス

AGPL-3.0 と商用のデュアルライセンス。[NOTICE](NOTICE) を参照。
