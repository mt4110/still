# Still アーキテクチャ仕様

この文書は Still の構成、機能の境界、変更時に必要な検証を規定する。削除と権限の条件は [安全性の不変条件](safety_invariants.md) に従う。画面の操作は [Desktop experience](DESKTOP_UX.md) を参照する。

## 構成

CLI、TUI、Desktop は同じ Rust 製品に含まれる。独立したプロセス間サービスは追加せず、機能ごとに公開窓口を持つモジュールで構成する。

| 所有範囲 | 窓口・実装 | 責務 |
| --- | --- | --- |
| 起動と入出力 | `src/lib.rs`、`src/bin/`、`src/cli.rs` | 引数とUIをユースケースに接続する。 |
| Library の調査と承認 | `src/scan/`、`src/plan/`、`src/tui/`、`src/actions/`、`src/journal/` | 調査、計画、承認後の操作と記録を扱う。 |
| ワークスペース調査 | `src/review/inventory*`、`src/review/artifacts*`、`src/review/desktop/scan.rs` | 容量の観測、生成物候補、ワークスペースの差分反映を扱う。 |
| 古いファイル | `src/review/stale/mod.rs` | CLIとDesktopで同じ調査を使う。条件とランキングは `criteria.rs` と `application.rs`、OSの読み取りは `filesystem.rs` が受け持つ。 |
| 一覧からのゴミ箱操作 | `src/review/file_trash/mod.rs` | 選択範囲、保持設定、項目単位の実行結果を扱う。移動・復元のOS操作は `macos.rs` が受け持つ。 |
| Desktopの画面 | `src/review/desktop/` | 入力、表示、作業の起動、画面遷移を扱う。古いファイルとゴミ箱の画面状態はそれぞれのパネルが所有する。 |
| 外部の調査先 | `src/review/{docker,kube,worktrees,app_storage}*` | Docker、Kubernetes、Git、アプリ保存域の固有ルールを扱う。 |

## 依存関係

1. 画面とCLIは機能の公開窓口を呼ぶ。判定基準を画面側で再実装しない。
2. 条件判定・並べ替え・集計は、OSやUIを呼ばずに、渡された値から決める。古いファイルの `criteria` は日時・容量の判定を、`application` は候補の順位と件数を扱う。ファイル名やメタデータの取得はアダプタで行う。
3. OS操作のアダプタはUIの状態に依存しない。macOSのゴミ箱とファイルの同一性を保つための操作はゴミ箱機能内に置く。この機能の永続的な「残す」は `src/review/keep.rs` から確認する。
4. 機能をまたぐ作業は、呼び出し元が各機能の公開窓口を組み合わせる。プラットフォーム固有の実装とテスト用アダプタは公開窓口に露出させない。既存のワークスペース、Docker、Kubernetes等のモジュールは順次この規則に移す。

`tests/architecture.rs` は `stale` と `file_trash` のRustソースを構文解析し、許可していないインポート・公開再エクスポート・修飾パス・規則が未登録のモジュールをCIで失敗させる。テストは規則違反の入力でも検証する。古い機能全体の依存グラフやRustマクロ展開後の参照はこの検査の範囲外。移行する機能は設計と検査対象を一緒に追加する。

## 古いファイルとゴミ箱の契約

| 項目 | 動作 | 検証 |
| --- | --- | --- |
| OLD-01 | 既定は90日・100 MiB。更新、アクセス、作成の最新日時を使う。Desktopでは更新日だけを使う設定と最小容量0 MiBを選べる。 | 実ファイルの日時を使ったテスト、macOSの画面E2E |
| OLD-02 | 選択フォルダを読めない場合は失敗。配下の一部が読めない場合は未読件数を付けて結果を返す。0件時には容量・日数で外れた件数を示す。 | ファイルシステムの権限テスト、macOSの画面E2E |
| OLD-03 | ホームの許可範囲を外れた場所、対象外の領域、リンクは走査対象にしない。初回走査で、表示順ごとの上位100件を求める。 | 範囲・保護条件・101件以上の順位テスト |
| TRASH-01 | macOSのフォルダ・検索一覧から、明示選択したファイルやフォルダをゴミ箱へ移す。読み取り専用で開いた場所は、画面で許可してから操作する。 | macOSの画面E2E、OSのゴミ箱を使う試験 |
| TRASH-02 | 復元は項目の同一性と元の場所を確認し、既存項目を上書きしない。一部に失敗したら失敗項目を再試行できる。 | 同名衝突、同時変更、再試行のテスト、macOSの画面E2E |

### 検証の実行

```sh
cargo test --locked --features desktop
cargo clippy --locked --all-targets --features desktop -- -D warnings
bash script/test_macos_e2e.sh
```

画面E2Eは、既存のStillとは別のmacOSウインドウを起動する。実際のeguiボタンに入力イベントを送り、ファイルシステムを使うワーカーの結果を検証する。古いファイルのフォルダ選択ダイアログの返却値とゴミ箱の保存先には、専用の合成フィクスチャを使う。バンドルと `result.json` は `target/still-desktop-e2e-*` に残る。製品ビルドにこれらの入力注入やテスト用保存先は含めない。

OSのゴミ箱を使う試験は `cargo test --locked --features desktop file_and_folder_round_trip_through_the_native_trash -- --ignored` で明示実行する。ファイルとフォルダの合成データを、同じプロセスでゴミ箱に移してから復元する。画面からmacOSのゴミ箱まで動かす場合は `bash script/test_macos_e2e.sh --system-trash` を使う。標準フォルダ選択を手動で確定する場合は `--native-picker` を追加し、ダイアログに表示される検証用の `fixtures` を選ぶ。

## Library の計画ワークフロー

1. **Scanner**: Uses `ignore` crate to walk directories efficiently but respects boundaries. Produces a list of `Entry`.
2. **Plan**: JSON representation of potential operations. Intermediate state allows manual review.
3. **TUI**: Ratatui-based interface to modify the Plan (e.g., change action for specific files).
4. **Executor**: Reads the Plan and performs actions (Quarantine, Trash). Use strictly local FS operations. **Purge (permanent deletion) is NEVER performed by the apply command.** Purging is exclusively a manual maintenance action on the Vault.

## Data Flow
`FS -> Scanner -> Plan(JSON) -> TUI -> Modified Plan(JSON) -> Executor -> Vault + Journal`

## Key Decisions
- **Rust**: For safety and performance.
- **Quarantine Vault**: To allow "undo" without relying on OS Trash (which might be emptied).
- **Two-Phase Commit**: Scan/Plan is separate from Apply to prevent "run and regret".
