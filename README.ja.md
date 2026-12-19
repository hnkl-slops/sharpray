<img src="assets/icon_256.png" alt="Sharpray" width="96" />

# Sharpray

[English](README.md) | [日本語](README.ja.md)

**Sharpray** は、同じローカルネットワーク（LAN / Wi-Fi）内でゲームの画面・コントローラー・マウス/キーボードを共有して遊べるデスクトップアプリです（Windows / Linux / macOS 対応）。

アカウント登録も PIN コード入力も不要で、同じネットワーク内の PC 同士ならアプリを開くだけですぐに繋がります。

## できること

- **ウィンドウ共有 / 画面全体の共有**: ゲームのウィンドウだけを選んで配信でき、配信を止めずに途中で別のウィンドウへ切り替えることもできます。
- **ゲーム音声の共有**: 映像と一緒にゲームの音声も配信します（ゲスト側でいつでもミュート可能）。
- **コントローラーの共有（最大4人）**: 手元の PC に繋いだコントローラーをホスト PC に認識させて、ローカルマルチ対応ゲームを一緒に遊べます。
- **マウス・キーボードの共有**: 手元のマウスとキーボードでもホスト PC を操作できます（配信中に `F9` キーでいつでも ON/OFF 切替）。
- **PC の自動検出**: 同じネットワーク内で配信中の PC が一覧に自動で出るので、クリック1つで接続できます（IP アドレス直接入力も可）。
- **FFmpeg の別途インストール不要**: 初回起動時に Cisco 公式の OpenH264（`v2.6.0`）ライブラリを自動ダウンロードしてキャッシュします。
- **日本語 / 英語対応**: OS の言語に合わせて自動で切り替わります（右上のボタンからいつでも変更可能）。

## 対応 OS

| 機能 | Windows | Linux | macOS |
| :--- | :---: | :---: | :---: |
| **画面を見る・パッド/マウス/キーボードを送る（ゲスト側）** | ○ | ○ | ○ |
| **画面を配信する・マウス/キーボードを受け取る（ホスト側）** | ○ | ○ | ○ |
| **相手のコントローラーを受け取る（ホスト側）** | ○ (`ViGEmBus`) | ○ (`uinput`) | ×※ |

*※macOS の仕様上、macOS をホストにした場合は仮想コントローラーを作れません（画面配信とマウス・キーボード操作は使えます）。macOS から Windows / Linux ホストに繋いでコントローラーで遊ぶことは可能です。*

## インストールと初回起動時の注意（証明書警告の解除）

Releases からダウンロードしたアプリはコード署名証明書で署名していないため、初回起動時に OS の保護警告が出ます。

- **macOS (`Sharpray.app` / `.dmg`)**:
  1. `.dmg` を開いて `Sharpray.app` を `Applications`（アプリケーション）フォルダへ入れます。
  2. 「開発元を検証できない」「壊れているため開けません」と出た場合は、ターミナルで以下を実行してください：
     ```bash
     xattr -cr /Applications/Sharpray.app
     ```
     （または **システム設定 → プライバシーとセキュリティ** 下部の **「このまま開く」** をクリック）
- **Windows (`sharpray.exe` / `.zip`)**:
  - 「Windows によって PC が保護されました」と出た場合は、**「詳細情報」** → **「実行」** を押してください。

## 使い方

1. 両方の PC で **Sharpray** を開きます。
2. ゲームを動かす PC で解像度（`720p 60fps` / `1080p 60fps`）を選んで **「配信を開始」** を押します。
3. もう片方の PC の左側にホストが出てくるので **「接続」** を押します。
4. 配信中のショートカットキー：
   - `F9`: マウス・キーボード送信の ON / OFF 切り替え
   - `F10`: 左上のメニューバーの表示 / 非表示切り替え

### ホスト側でコントローラーを受け取るための準備

- **Windows ホスト**: 相手のコントローラーを Xbox 360 パッドとして認識させるため、[ViGEmBus ドライバ](https://github.com/nefarius/ViGEmBus/releases) をインストールしてください。
- **Linux ホスト**: `/dev/uinput` への書き込み権限が必要です（`input` グループへの追加や `udev` ルール設定など）。

## 開発・ビルド方法

Rust（`1.93` 以降）と `libclang` が必要です。

Ubuntu / Debian 系 Linux の場合のみ、ビルド前に以下のパッケージを入れてください：

```bash
sudo apt-get update
sudo apt-get install -y pkg-config clang libasound2-dev libclang-dev libdbus-1-dev \
  libegl-dev libgbm-dev libpipewire-0.3-dev libudev-dev libx11-dev libxcursor-dev \
  libxrandr-dev libxi-dev libxcb1-dev libxkbcommon-dev libwayland-dev libvulkan-dev
```

[`just`](https://github.com/casey/just)（または `cargo`）で起動・テストできます：

```bash
just dev      # 開発起動 (cargo run --bin sharpray)
just run      # リリース最適化起動 (cargo run --release --bin sharpray)
just pair     # 1台のPCで2画面立ち上げてホスト＋ゲストの接続テスト
just test     # テスト実行 (cargo test --workspace)
```

## ライセンス

MIT または Apache-2.0

*OpenH264 Video Codec provided by Cisco Systems, Inc.*
