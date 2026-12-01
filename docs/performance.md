# Performance

速度とメモリの基準値だけを記録する。過去の測定値、原因調査、最適化の経緯は git 履歴に残し、
この表には現在の基準だけを置く。

## 計測コマンド

subject は `scripts/setup_subjects.sh` が固定コミットで取得する（`--list` で
pin 一覧、引数で個別指定）。redmine と gitlab は解析対象のディレクトリだけを
sparse checkout する。表の値は同じ pin での計測なので、subject を更新したら
基準値も測り直す。`subject/sample` だけは repo 同梱。

### CLI

~~~bash
./scripts/setup_subjects.sh              # 固定コミットで subject を用意
./scripts/benchmark.sh <path> [runs]
/usr/bin/time -l target/release/tyda <path> >/tmp/tyda_cli.out
~~~

速度は複数 run、メモリは max RSS を記録する。大規模 Rails は
`subject/gitlab/app` のように対象範囲を明示する。

`TYDA_GUARD_STATS=1` で、解析の安全弁（深さ・回数・サイズの上限）が発動した回数を種類ごとに stderr へ出す。
通常のコードで発動している上限は推論を落としている候補なので、上限を動かす前後でこの値と RBS の差分を比べる。
発動しない限り counter に触れないため、ホットパスに影響しない。

`TYDA_PRELOAD_TIMING=1` で preload の内訳（stdlib index / user RBS・RBI / rails schema・
routes / DSL 検出 / pool build）を、`TYDA_MEMORY_BREAKDOWN=1` で projection 後の registry の
deep byte 内訳（method body / call site / container / constant+ivar / resolve_params_cache /
stdlib lazy loader / 保持中の file source / sym interner）を stderr に出す。checkpoint 行は
max RSS（`rss=`）と実測 RSS（`live=`）を併記する。両方 off のときは env var の存在チェック
のみでホットパスに影響しない。

### 型カバレッジ計測

`--coverage` は推論サイトの snapshot を追加で保持するため、通常の RBS CLI と同じ速度・
メモリ基準には混ぜない。型カバレッジを記録するときは、通常の性能計測とは別 run として
次を使う。

~~~bash
cargo run --release -- --coverage <path> > target/coverage.json
~~~

通常の compact scan は snapshot を記録しないため、`--coverage` を付けない既存の CLI は
この機能による追加メモリを負わない。デフォルト経路の推論結果が変わっていないことは、
通常の RBS snapshot の byte comparison で確認する。coverage の型分類には深さ・ノード数の
上限があり、極端な型構造は `untyped` に安全側で倒す。

### LSP

~~~bash
./scripts/benchmark_lsp.sh [runs] [subject_path] [release|debug]
TYDA_LSP_BENCH_ROOT=subject/gitlab/app cargo test --release bench_initialize_analysis_mastodon_scale -- --nocapture
cargo test --release bench_workspace_rescan_mastodon_scale -- --nocapture
~~~

正式値は release build、原則 3 runs。workspace scan、first / cached / dirty display、max RSS を
分けて見る。initialize の cold path と通常 display は別の基準にする。

## CI の性能ゲート

`.github/workflows/performance.yml` はまず `performance-build` で base と head の
release binary、および同じ `vendor/rbs` を一度だけ作って artifact にする。その後、
各 subject を別 runner の matrix job で計測し、同じ binary pair に対して CLI 全体解析と
LSP workspace scan の速度・最大 RSS を比較する。対象は Ruby-only の小→中、Rails の
小→中→大の順に並べている。PR は 3 回、main push と手動実行は 5 回、解析 worker 数は
2 に固定する。matrix は最大 10 job を並列に実行し、各解析 job の上限は 10 分とする。

TypeProf PR #449 の4対象は、TypeProf自身（v0.32.0）、Optcarrot、RubyGems.org、Redmine
である。Tydaの4 subject も同じ repository revision に揃え、Redmine は TypeProf と同じ
v7.0.1 の commit を使う。RubyGems source (`ruby/rubygems`) と RubyGems.org
(`rubygems/rubygems.org`) は別 subject として扱う。RubyKaigi由来のRails素材には
`kaigionrails/conference-app` を追加した。これらはCIのmatrix対象を増やすもので、ローカルの
snapshot対象は増やさない。

対象を追加するときは `setup_subjects.sh` に remote と commit を追加し、workflow の
matrix に subject名・解析path・timeoutを追加する。base/headのbinary buildは増えず、
subjectごとの解析だけが独立runnerで増える。optcarrot の base がまだ timeout する場合は、
同 subject のみ base timeout を30秒の比較上限として扱う。headがその上限内に収まらない
場合は失敗し、timeoutしたbaseのRSSは比較対象から除外する。

Performance は実行時間とメモリだけを判定する。性能は要件なので、`approved-analysis-change`
ラベルでは許可しない。推論の精度と coverage は、ラベルで許可できる `Analysis compatibility` で
比較する。

build job は base/head を別々の Cargo target directory でビルドする。worktree間で target
directory を共有すると、Cargoが別revisionのworkspace crateを再ビルドせず、baseのbinaryを
headとして計測する可能性があるためである。target directory自体は保存せず、CIのRust
compile jobは `CARGO_INCREMENTAL=0` と sccache の GitHub Actions backendでコンパイラ成果物を
再利用する。matrix job は Rustを再ビルドせず、artifactのbinaryを `TYDA_RBS_DIR` で同じRBSへ
向ける。LSPはテスト harnessを再ビルドせず、同じrelease binaryを軽量なLSP clientから駆動する。

手元で同じ比較を行う場合は、subject と vendor/RBS を用意したうえで次を実行する。

~~~bash
TYDA_PERF_BASE_REF=origin/main ./scripts/benchmark_ci.sh
~~~

単一 run の揺れで失敗しないよう中央値で比較し、時間は 5% 超、メモリは 10% 超で warning を出す。
時間が 10% 超かつ 50ms 以上、または max RSS が 20% 超かつ 8MiB 以上増えた場合に CI を失敗させる。
小さな劣化を許容しつつ、実質的な回帰は PR の段階で止めるための初期値である。基準を別 runner の
過去値と比較せず、base/head を同じ job で測ることで CPU や runner の世代差を打ち消す。

実行時挙動に関わる変更は全 subject で比較する。warning は再現性を確かめ、実質的な劣化は設計を
見直して解消する。判断には既存の CI 閾値と大規模 OSS の処理時間・ピーク RSS を使う。CI の並列度は
GitHub の利用枠に合わせ、検証対象を減らさず待ち時間で調整する。

subject は代表例であり、最適化の対象ではない。gate が落ちたときに、subject で使われるメソッド・
クラス・gem・ファイル構成だけを特別扱いしたり、本来は一般に行う推論を subject が使うものに限定
したりして通してはならない。これは性能テストのハックで、ほかのプロジェクトでは推論品質か速度が
落ちる。原因をアルゴリズムやデータ構造の水準で特定し、どの Ruby コードにも同じように効く改善で
解消する。一般的な改善で要件を満たせない場合は、劣化と理由を PR に書いて相談する。

GitHub の branch protection では、この workflow の `performance` gateだけを required に設定する。
gateは対象scopeで `performance-build` と全ての `performance (<subject>)` matrix jobの
successを要求し、対象外scopeでは分類成功と依存jobの全skipを確認した場合だけsuccessを
返す。matrix個別jobは結果の確認と失敗箇所の特定のために残す。

## 解析出力の互換性ゲート

`Analysis compatibility` workflow は、Performanceの速度・メモリ比較とは別に、base/headを
それぞれのGemfile.lockからvendorしたRBSでビルドする。`sample` と代表的なpinned OSS subjectに
対して、次の3つを別々の step で比較する。RBS更新そのものによる推論改善もこの比較対象に含まれる。

| step | 比較する内容 |
|---|---|
| Compare RBS output | CLI の RBS 出力を byte 単位で比較する |
| Compare diagnostics | `--diagnostics` の出力を byte 単位で比較する |
| Compare typed coverage | `--coverage` の counter を比較する |

各 step は差分があると単独で失敗するが、後の step も実行する。1 回の CI で、どの比較に差分が
あるかがすべて分かる。coverage は `declarations` / `references` と各 `by_kind` の counter を
比較し、解析対象ファイル数の減少、`typed` または tracked site の減少、`unknown` の増加を失敗、
`untyped` の増加を warning とする。後者には `unknown` から `untyped` へ改善したケースを回帰扱い
しない意図がある。

差分があれば通常は失敗する。推論の差分は、それまでの推論や診断の誤りを直した結果であることも
多いため、差分を確認したMaintainer/AdminがPRに `approved-analysis-change` を付けて許可できる。
比較は `Analysis` workflowがcommitとラベルの付け外しの両方で実行し、ラベルを付けると同じcheckが承認付きで再実行される。このラベルは現在のcommitにだけ有効で、`synchronize` 時に自動削除される。比較の実行自体が
失敗した場合は、ラベルがあっても許可しない。

結果は人間と agent の両方が読めるように、次の3段で残す。

- gate job `analysis-compatibility` の Job Summary に、全 subject の比較結果を1つの表で出す。
- `analysis (<subject>)` job の Job Summary に、比較結果と diff の先頭を出す。job log には
  各 diff を折りたたみの group で出す（既定は5000行まで）。
- artifact `analysis-comparison-<subject>` に、完全な `output/<mode>.diff`、
  `coverage/result.json`、機械可読な `summary.json` を保存する。`summary.json` は各比較の状態、
  diff の追加・削除行数、typed の増減、diff ファイルへの相対 path を持つ。

性能の結果は subject ごとに `target/performance/<subject>/result.json` として artifact に保存する。
CI log と artifact を正本とし、PRへの自動コメントは投稿しない。これにより、GitHubのbot commentに
対するメール通知設定に依存せず、通知の増加を避ける。

手元で1 subject の3つの比較をまとめて実行するときは `scripts/run_analysis_compatibility.sh` を使う。

warning が継続する場合や runner 環境が変わった場合は、まず複数回の結果を確認してから閾値を見直す。
性能計測の対象を追加するときも、同じ測定順序・worker 数・subject pin を維持する。

計測のプロセス監視と結果比較は Ruby の `scripts/measure_process.rb` と
`scripts/compare_performance.rb` で行う。coverage は `scripts/coverage_ci.sh` と
`scripts/compare_coverage.rb` が担当し、プロセス監視は同じ `measure_process.rb` を共有する。
解析比較の要約は `scripts/summarize_analysis.rb` が作る。

### CI subjects

| 分類 | subject | 規模の目安 | 解析 path | pinned commit |
| --- | --- | --- | --- | --- |
| Ruby-only | `rack` | 小 | `subject/rack` | `ca8a404704ed043797c4f9d482c97d722c0dc719` |
| Ruby-only | `rake` | 小 | `subject/rake` | `353f51da83616397b50b01ccc5c39607811ad691` |
| Ruby-only | `optcarrot` | 小 | `subject/optcarrot` | `c215378a27b2dce8d8e5d98a3ed75e0354c5a840` |
| Ruby-only | `typeprof` | 中 | `subject/typeprof/lib` | `e20d7783c85911c601c8b535cd174f2951f4c430`（v0.32.0） |
| Ruby-only | `rubygems` | 中 | `subject/rubygems` | `f72d9d9f9e42a246e5301f8f6492e8258134baee` |
| Rails | `conference-app` | 小 | `subject/conference-app` | `12e49b9d8d35b2fbbec419e756cffca8bed2a800` |
| Rails | `redmine` | 中 | `subject/redmine` | `752772866745192659850a632cd2c7a159856994`（v7.0.1） |
| Rails | `rubygems.org` | 中 | `subject/rubygems.org` | `2abc82667d02ef7ae3a1433d621c1f7463985c6d` |
| Rails | `mastodon` | 中 | `subject/mastodon` | `eb848d082afc8864b2aa15858f414e4867902c65` |
| Rails | `gitlab` | 大 | `subject/gitlab/app` | `088eaeded42c93b4cbb0389b567e2f48d5b08b7c` |

## 現在の基準値

### CLI

| subject | 規模 | elapsed | max RSS |
| --- | --- | ---: | ---: |
| `subject/sample` | 小 | 0.03s | - |
| `subject/rack` | 小 | 0.08s | - |
| `subject/rake` | 小 | 0.05s | - |
| `subject/rubygems` | 中 | 3.0s | 122MB |
| `subject/mastodon` | 中 | 0.88s（3 runs、2026-08-27） | 147–161MB |
| `subject/gitlab/app` | 大、6,455 files | 1.84s（6 runs 中央、2026-08-27、compact-scan 0.75s） | 283–297MB（6 runs、range） |
| `subject/optcarrot` | 小、42 files | 0.30s（3 runs 中央、2026-09-05、worker 2） | 54–61MB（3 runs、range） |
| `subject/gitlab`（全体） | 大、11,735 files | 3.2s（1 run、2026-11-30、user CPU 12.0s） | 530MB（1 run） |

gitlab 全体は CI の対象外で、2026-11 時点の main では 120 秒以内に終わらなかった。原因は
`resolve_method_param_refs_from_call_sites_for_classes` が呼び出し元の文脈をたどって引数の型を
解くとき、入れ子の `resolve_deferred_refs_for_context` が毎回新しい memo で同じ (class, type) を
解き直し、hop ごとに分岐が増えていたこと。クラスごとの読み取り専用区間に `DeferredHopMemoScope`
を張ると、gitlab/app・mastodon の RBS 出力は byte-identical のまま全体が 4.4 秒になった。
`app/services` と `lib/gitlab`・`lib/api` が揃うと発生し、各ディレクトリ単体では再現しない。

2026-11-30 には gitlab 全体が user CPU 36 秒・peak RSS 14–15.6GB に悪化した（gitlab/app・mastodon は
正常）。`TruthyProjection` などの射影は、中身を解いた結果がまだ参照なら一段深く解き直す。ivar の保存値が
別メソッドの引数（`params.delete(:user)` の `params`）を読んでいると、その文脈では決して具体型に
ならないのに、解き直すたびに呼び出し元の引数に残った `@user` を展開し、型が段ごとに倍になっていた。
これまでは `DEFERRED_REF_MAX_DEPTH` = 16 で打ち切られて見えなかったが、上限を 256 に上げた変更で
表に出た（`Users::UpdateService#synced_attributes`）。引数参照を含む射影は解き直さず call-site の
replay に任せると、gitlab 全体は 3.2 秒・530MB に戻り、`TYDA_GUARD_STATS=1` の `DeferredRefDepth` は
0 回になった。RBS 出力は gitlab 全体以外の subject で byte-identical。gitlab 全体は修正前の
binary が完走しないため、修正前が書き出せた先頭 96.5% が一致することを確認した。

`--diagnostics` は targets に加えて workspace context を読むため、通常の RBS render と別軸で
比較する。

### LSP

| subject | workspace scan | rescan | first display | cached / dirty display | scan 後 RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| `subject/gitlab/app` | 0.44–0.50s（3 runs、2026-08-27、6,458 files） | 5ms（no-op、6,458 known files） | 1–2ms | 0–2ms | 177–184MB（phys footprint、5 runs range） |
| `subject/optcarrot` | 0.45s（3 runs、2026-09-05、42 files、worker 2） | - | - | - | 53–58MB（3 runs、range） |

subject、build mode、run 数が違う値を同じ行へ混ぜない。手元の非公開プロジェクトを
subject にする場合は `TYDA_EXTRA_SUBJECT` で指すことができるが、再現できない値は
この表に載せない。

`bench_memory_breakdown_mastodon_scale` の `[true]` 行による gitlab/app の RSS 帰属
（merged registry を materialize した後、= hover を 1 回叩いた状態）:

| holder | 実測 |
| --- | ---: |
| merged workspace registry | 約60MB |
| stdlib lazy loader（共有 method body / type を含む） | 約33MB |
| workspace state shells + dep graph | 約22MB |
| user RBS + Rails project types | 約15MB |
| per-file snapshots（共有分を除いた正味） | 約5MB |
| floor（全 holder を drop し `mi_collect` 後も残る量） | 約120MB |

floor は 1,200 files の mastodon で約48MB、6,458 files の gitlab で約120MB と workload に比例する。
live data ではなく allocator の retain / fragmentation で、単一 worker（`TYDA_LSP_ANALYSIS_THREADS=1`）
でも約114MB 残るため thread stack や cross-thread heap が主因ではない。RSS をさらに削るなら
snapshot の殻ではなくここが最大の残件。

per-file snapshot の殻は `TypeRegistry` 688B → 360B（snapshot が populate しない 8 つの
collection を `RegistryColdTail` に box 化）、`WorkspaceFileEntry` 1080B → 752B。gitlab/app の
6,458 snapshots で殻の合計は 12.7MB → 8.7MB。プロセス全体の footprint 差は run 間の揺れ
（±4MB）に埋もれる。

## allocator（mimalloc）の扱い

mimalloc は速度面で load-bearing。system allocator に差し替えると gitlab/app の max RSS は
約265MB まで下がるが、elapsed が 4.1–4.6s（約2倍）に悪化する。したがって RSS 削減を
allocator 差し替えで狙わない。

CLI の約135MB（LSP は約120MB）は live data ではなく mimalloc の retain / fragmentation で、
`mi_collect` を呼んでも、全 holder を drop しても残る。この分を削る唯一の手段は
**transient な allocation 量そのものを減らすこと**で、holder の shrink では動かない。

逆に、CPU を削ると peak RSS はわずかに上がることがある。並列 worker が速く進む分だけ
同時に in-flight な per-file データが増えるためで、`[mem]` の live 側（`after-projection`
の deep 内訳）が変わっていなければ回帰ではない。

mimalloc v3 は Linux で大きな OS 確保に `MADV_HUGEPAGE` を付ける。`no_thp` feature で外すと、
THP が `madvise` の環境では CLI の max RSS が rack 65→37MB、mastodon 129→79MB、gitlab/app
316→262MB に下がる。ただし TLB miss が増え、Rails や大規模 subject の CPU 時間が 3〜7% 増える
（PGO build 同士の比較、mastodon・redmine 15 runs、gitlab/app 8 runs）。LSP の RSS は変わらない。
速度を優先して huge page は残している。

## per-file analysis の allocation churn（2026-08-26）

samply（gitlab/app、idle thread を除いた active sample 基準）での上位:

| 項目 | before | after |
| --- | ---: | ---: |
| `detect_dsl_libraries_from_source_text`（`str::contains` × 67） | 11.2% | 0% |
| Type の clone / drop / hash / eq / alloc 合計 | 約44% | 約44% |
| SipHash `Hasher::write` | 4.6% | 3.5% |
| active sample 合計 | 7,953 | 7,356 |

対処:

- `detect_realtime_dsl_from_source` は `ActiveSupportConcern` しか使わないので、
  67 marker 全走査をやめて 3 marker だけ見る。
- 全 marker 走査（project 全体 scan / `--dsl` 検出）は 2 byte prefix の bitmap で
  1 pass に畳む。marker 表に無い pattern は `str::contains` に fallback するので、
  表が古くなっても検出結果は変わらない。
- recursion guard / memo の `HashSet` `HashMap`（`visiting`、`memo`、
  `merged_stdlib_classes`、`merged_external_classes`）を Fx hasher へ。いずれも
  membership 専用で iterate しないため出力順に影響しない。
- `merge_external_type_class` の `shared_*` 中間 Vec は borrow を切るためだけの存在なので、
  push 時に clone せず move する。

結果: compact-scan 1.04s → 0.88s（-15%）、user CPU 8.64s → 7.71s（-11%）、
RBS 出力と `--diagnostics` は byte-identical。

## render の profile 内訳（2026-08-26）

`final-resolution+render` バケット（gitlab/app で約0.45–0.49s、全体2.1–2.3sの約21%）を
samply（`write_rbs_from_registry` 実行中のサンプルを、プロセス起動からの累積時刻で
window 抽出）で内訳を見ると、`src/rbs/render.rs` 自身（文字列組み立て・書き込み）は
window 内 active sample の1%未満で、残り99%超は `TypeRegistry::build_output_class_info`
が呼ぶ遅延解決（`resolve_params`・`resolve_deferred_refs_*`・`resolve_method_*_refs`・
`Type` の clone/hash/eq/drop）が占める。一時計測（`Instant` を resolve 呼び出しと
`write_class_body` に個別に仕込み、chunk 内 rayon worker で集計→ revert 済み）でも
resolve : format ≈ 98 : 2（合算 nanos）で一致する。

対処（render.rs のみ、resolution アルゴリズムは変更していない）:

- 各クラスの出力 `Vec<u8>` を `Vec::new()` から `with_capacity`（method / constant / mixin /
  alias 数からの粗い上限見積り）に変更し、`write!` で伸びるたびの再確保を避ける。
- `format_method_sig` / `format_signature` / `format_param` / `format_block_signature` 系を、
  `String` を組み立てて `Vec<String>` に collect → `join` → 上位の `format!` に詰め直す
  多段構成から、`write!`/`write_all` で出力先バッファへ直接書く構成に置き換え（中間
  `String` allocation を除去）。
- `write_rbs_from_classes`（LSP 単一ファイル render）と `write_rbs_from_registry`
  （CLI chunk render）で重複していたクラス本体の書き出しロジックを `write_class_body`
  へ一本化。

結果: gitlab/app・mastodon（full）・mastodon/app とも RBS 出力は byte-identical。
resolve が全体の98%以上を占めるため、render 側の allocation 削減は elapsed に測定可能な
差を出さない（3 runs: 2.14–2.32s、変更前の2.13–2.22sと同じ揺れの範囲内）。

## render の遅延解決の重複除去（2026-08-26）

上節で残件とした resolve 側（`build_output_class_info` が呼ぶ遅延解決）を、出力を変えない
範囲で削った。一時 counter（`build_method_sig_for_receiver` と `resolve_params` に atomic を
仕込み、gitlab/app を 1 回流して revert）で取った内訳:

| 項目 | 実測 |
| --- | ---: |
| `build_method_sig_for_receiver` 呼び出し | 154,750 |
| うち distinct な (class, method, singleton) | 152,480（重複は1.5%のみ） |
| `resolve_params` 呼び出し | 537,795（うち frozen cache miss 65,243） |
| miss のうち `param_infos` が空（即 return） | 64,208（99.8%） |
| `MethodReturnRef` 解決内の `resolve_params` | 393,552 |
| うち解決済み型に `ParamRef` を含まない | 385,988（98.1%） |
| 遅延 ref が残っている return type | 15,882 / 150,659（10.5%、`ReceiverMethodRef` 12,782・`MethodReturnRef` 5,217） |
| `resolve_deferred_refs_for_context` の早期 return | 432,836 / 557,805 |
| `instance` を含む signature | 16 / 154,750 |

分かったこと:

- 同一 (class, method) の再解決は1.5%しかないので、render pass scope の memo は効かない。
  param の frozen cache も 88% は hit し、miss もほぼ「引数なし」の即 return で安い。
- 実際の重複は「解決結果に `ParamRef` が無いのに、その手前で毎回 param を解決していた」
  ことと、「値が変わらないのに Type を deep clone していた」ことの2つ。

対処（解決アルゴリズムと解決順序は変更していない）:

- `MethodReturnRef` 解決で、`resolve_param_refs_from_resolved` が `params` を読むのは
  到達可能な `ParamRef` / `KeywordParamRef` に当たったときだけ。これは
  `type_contains_param_ref` の判定と再帰対象が完全に一致するので、false なら
  `resolve_params` ごと省く（393,552 → 7,564 回）。
- `resolve_instance_type_in_sig` は `instance` を含まない signature に対して
  「同じ値の deep clone を書き戻すだけ」なので、先に走査して含まなければ何もしない。
- `resolve_deferred_refs_for_context` に owned 版を足し、ref を含まない入力を deep clone
  せずそのまま返す（render の return type path で使用）。
- 遅延 ref memo の key `(SharedName, bool, Type)` を `Arc<DeferredKey>` に置き換え、
  hash を構築時に1回だけ計算して保持する。memo と `visiting` の両方を同じ key で引くため、
  従来は 1 node あたり Type の deep hash が3–4回・deep clone が2回走っていた。
- `resolve_method_in_subclasses_refs` の `visited` を `Vec` の線形 `contains` から
  `FxHashSet` へ（membership 専用、探索順と結果順は不変）。widen な継承ツリーで quadratic。
- `lookup_ivar_type_through_ancestors` の祖先ループから `String` 確保を除去（`&str` で辿る）。

`resolve_block_return_refs` の省略は**できない**: `BlockReturnRef` を含まない型に対しても
`Type::Union` を `from_type_vec_preserve_untyped` で正規化し直しており、これが出力に効いている
（省くと gitlab/app で `nil | untyped` が `untyped | nil` になる差分が296行出る）。この関数は
実質 normalizer を兼ねているため、per-method の return type deep clone 1回は残る。

結果（gitlab/app、pre/post を交互に 6 pair、`nice -n 19`）:

| 指標 | before | after |
| --- | ---: | ---: |
| `final-resolution+render` | 0.472–0.541s（平均0.499s） | 0.399–0.459s（平均0.425s） |
| elapsed | 2.16–2.46s（平均2.33s） | 2.14–2.25s（平均2.19s） |
| max RSS | 302–320MB | 295–305MB |

window profile 内の `Type` の deep hash は 7.6% → 2.2%、`resolve_method_in_subclasses_refs` は
2.7% → 上位40圏外。RBS 出力は gitlab/app・mastodon（full）とも byte-identical、
mastodon/app/models の `--diagnostics` も集合一致。

残件: window 内は依然として `Type` の clone / drop / eq / cmp と allocator が約30%で、その多くは
Union の再構築（`from_type_vec_preserve_untyped` の正規化）と memo の値 clone に由来する。
`infer_attr_type_from_initialize` / `resolve_attr_reader_return_type` は render では memo されず
毎回 call site を走査するが、深さ依存の結果を共有 cache に載せることになるため、
byte-identical を担保するには別途 purity の確認が要る。

## 名前空間解決の string / Vec churn（2026-08-27）

samply（gitlab/app、idle thread を除いた active sample 基準）で、`Type` の値操作より上に
名前解決そのもののオーバーヘッドが出ていた。

| 項目 | before | after |
| --- | ---: | ---: |
| `StrSearcher::new` + `TwoWaySearcher`（`"::"` パターン検索） | 4.1% | 0%（`is_contained_in` 0.9% のみ） |
| `format!` 機構（`fmt::write` + `write_str` + `format_inner`）@ compact-scan | 3.7% | 上位圏外 |
| SipHash `Hasher::write` | 2.5% | 1.5% |
| `resolve_scoped_class_ref_borrow`（inclusive） | 4.5–5% | 1.3% |

原因と対処:

- `trim_start_matches("::")` / `rfind("::")` は `&str` pattern なので呼び出しごとに
  `TwoWaySearcher` を構築する。2 byte の needle には無意味なので `NamePath`
  （`trim_scope_prefix` / `rfind_scope_sep` / `contains_scope_sep`）の byte 走査へ置き換える。
  `starts_with` / `strip_prefix` は std 側が直接 memcmp するので触っていない。
- 名前空間結合の `format!("{scope}::{name}")` を exact-capacity な `sym::join_scope` へ。
  `format!` は `String` を無指定容量から伸ばすため、この 1 箇所が per-file analysis 内で
  最大の `RawVec::finish_grow` 発生源だった。
- `resolve_scoped_class_ref_borrow` の scope 走査（enclosing→top）は最初の scope が最長なので、
  ループ全体で 1 本のバッファを `clear` + `push_str` で使い回す（走査あたり 1 allocation）。
- `resolve_method_call_owners_inner_refs` は全 arm が「nested の結果を伝播」か
  「一致したクラスを返す」のどちらかで、必ず要素 1 個の `Vec` しか作らない。
  戻り値を `Option<(&str, bool)>` にして lookup ごとの `Vec` 確保を消す。
- `sym` interner の shard set は membership 専用（`interner_stats` は順序非依存に集計）なので
  SipHash → Fx。shard 選択で既に Fx hash を 1 回払っている。
- `class_or_ancestors_include_module` の BFS は node / mixin ごとに `String` を確保して
  `HashSet<String>` に入れていた。registry 側の値は元から `Arc<str>` なので
  `FxHashSet<SharedName>` にすると refcount 加算だけになる。

結果（gitlab/app、pre/post を交互に 4 pair、`nice -n 19`）:

| 指標 | before | after |
| --- | ---: | ---: |
| compact-scan | 0.923–0.935s（平均0.931s） | 0.772–0.807s（平均0.790s） |
| elapsed | 2.12–2.28s（平均2.19s） | 1.94–2.00s（平均1.97s） |
| max RSS | 305–316MB | 299–311MB |

`[mem]` の deep 内訳（`after-projection` 63.6MB、bodies / call_sites / containers /
param_cache とも）は完全に一致し、live data は変わっていない。減っているのは transient な
allocation 量に対応する allocator の high-water 分だけ。LSP workspace scan は 579ms で回帰なし。
RBS 出力（gitlab/app・mastodon full）と mastodon/app/models の `--diagnostics` は byte-identical。

試して**やめた**もの:

- `merge_external_type_class` の methods ループ前に `data.methods` / `method_index` を
  `reserve` する。lazy stdlib merge は per-file registry に対して走るので、
  over-provision した map の殻が 6,455 files 分積み上がり max RSS が +5MB。
  compact-scan は変わらなかったので差し引きマイナス。
- param cache（`resolve_params`）の `Arc<Vec<Param>>` をそのまま返す共有化。
  cache hit の deep clone は inclusive で 1.4% しかなく、`build_method_sig_for_receiver` が
  `params.retain` と `params[0].param_type` の 2 箇所で条件付きに書き換えてから
  `MethodSig` に move するため、`MethodSig` 側の型変更まで巻き込む。効果に対して面積が大きい。
- rayon worker ごとの scratch 使い回し（per-file の `TypeRegistry` / buffer 再利用）。
  compact-scan 内の allocator sample は 6.3%、`retain_file_facts` は inclusive 2.0% しかなく、
  「全 buffer が files 間で確実に clear される」ことを保証する面積に見合わない。

## 遅延解決クラスタの実測比重（2026-08-27）

`samply`（gitlab/app、`CARGO_PROFILE_RELEASE_DEBUG=1`、idle stack を除いた active sample
基準）で、遅延解決の関数群を含む stack だけを窓として切り出した内訳。**この塊は active
sample の 13.2%** で、以前の「inclusive 28% / 26%」は idle と I/O を含んだ見積りだった。

| 窓内の self time | 割合（窓内 / active 全体） |
| --- | ---: |
| `Type` の clone / drop / eq / Ord / hash | 24.9% / 3.3% |
| memcmp + memmove | 9.2% / 1.2% |
| allocator（mi_malloc / mi_free / retire / `finish_grow`） | 8.9% / 1.2% |
| `MethodIndex::get` | 4.1% / 0.5% |
| union 正規化（`collect_union_parts` / `subsume_literals` / `Type::cmp`） | 6.6% / 0.9% |

つまりクラスタ内の `Type` churn を**全部消しても上限は active の 3.3%**で、
`final-resolution+render` の 0.4s に対して 0.05–0.08s が天井。実際に効いたのは
`MethodIndex::get` の 1 件だけだった。

一時カウンタで採った呼び出し実績（gitlab/app）:

| 対象 | 呼び出し | memo key 生成 | memo hit |
| --- | ---: | ---: | ---: |
| `resolve_call_site_type_from_caller_context` | 5,804,904 | 2,384,502 | 5,347（0.22%） |
| `resolve_deferred_refs_depth` | 1,925,576 | 1,390,106 | 112,829（8.1%） |
| `resolve_deferred_refs_for_context`（hop） | 439,747 | 53,081 | 30,272（57%） |
| `MethodIndex::get`（frozen） | 2,166,688 | - | 12,127,907 probe（5.6/lookup） |

入れた対処:

- caller-context walk が書き換えるのは `ParamRef` / `KeywordParamRef` だけで、他の node は
  子から再構築しても入力と一致する。例外は `Type::Union` の
  `from_type_vec_preserve_untyped` による再正規化（これは出力に効く: 全 5.80M 呼び出しのうち
  795 件が「param ref 無しなのに値が変わる」）。両方を含まない subtree を先読みで弾く
  （3,724,918 / 5,804,904 = 64%）。
- `MethodIndex` の frozen entry に名前先頭 8 byte を big-endian u64 で持たせる。識別子に NUL は
  無いので u64 順は `str` 順と一致し、同値は full name へ落ちるので**配列順と iteration 順は不変**。
  1 lookup 5.6 probe が interned 名前を deref しなくなる。24B/entry（+8B、gitlab で live +1.2MB、
  max RSS の run 間揺れに埋もれる）。

結果（gitlab/app、pre/post を交互に 6 pair、順序も交互、`nice -n 19`）:

| 指標 | before | after |
| --- | ---: | ---: |
| `final-resolution+render` | 0.367–0.440s（平均0.407s） | 0.355–0.398s（平均0.372s） |
| `merge` | 0.443–0.473s（平均0.455s） | 0.433–0.453s（平均0.444s） |
| elapsed | 1.815–2.073s（中央1.851s） | 1.797–1.912s（中央1.836s） |
| max RSS | 277–303MB | 283–297MB |

`MethodIndex::get` の profile sample は 418 → 350（うち memcmp 184 → 66）。
LSP workspace scan は gitlab/app で 442–500ms（3 runs）で回帰なし。RBS 出力（gitlab/app・
mastodon full）と mastodon/app/models の `--diagnostics` は byte-identical。

試して**やめた**もの:

- caller-context walk の識別スキップ**単体**では wall clock が動かない。省けるのは memo key の
  deep clone と hash だが、その memo の hit 率が 0.22% しかなく元から仕事量が小さい。
  measurable な差になったのは `MethodIndex` と合わせてから。
- 遅延 ref memo から container node（`Union` / `Hash` / `Record` …）の key を落とす。
  key 生成 1,390,106 件のうち container は 342,911 件で hit は 11,001 件しかないが、
  `visiting` による cycle cut が container で 3,463 件実際に起きているので、
  落とすと cut 位置が変わり出力が変わりうる。
- 祖先探索 `resolve_method_call_owners_inner_refs` の `seen` 線形走査に fingerprint（末尾 8 byte
  + 長さ）の fast-reject を足す。memcmp sample は 157 → 132 に減るが、fingerprint 計算と
  24B 化した要素のぶんで関数の inclusive sample が 998 → 1,185 に増えて差し引きマイナス。
  この関数の memcmp は `seen.contains` 由来が主ではない。
- caller-context walk の `Union` arm に「子が変わらなければ再正規化しない」を入れる。
  上記 795 件がそこで変わっているので byte-identical を破る。

残件（クラスタ外の実測上位）:

- `open()` / `read()` の syscall が active sample の 20–25%。6,455 files の 1 file 1 open で、
  algorithmic な重複ではない（macOS 側のコスト）。
- `resolve_method_call_owners_inner_refs` が inclusive で active の 7.9%。ただし呼び出し元の
  ほとんどは compact-scan（`InferenceEngine::infer_node_type` 系）で、そこは per-file registry が
  mutable なため `owner_lookup_cache` / `first_owner_cache` が無効。遅延解決経由は 4% 程度。
- `resolve_params_inner` は caller-context 経路で param 列を毎回作り直して 1 個だけ使う。
  ただし cache が効く経路（`PARAM_TABLE_MODE`）の deep clone は窓内 6 sample しかなく、
  実費は `visiting` 依存で cache できない再計算側にある。

## 起動と定数倍の削減（2026-11-18）

Linux 4 core、release build、`perf record -e cpu-clock:u` の profile から、出力を変えずに
消せる固定費を削った。各 subject は main と交互に 7 runs（gitlab/app は 5 runs）の中央値。

| 変更 | 効いた場所 |
| --- | --- |
| stdlib index を RBS file ごとに 1 回の行走査で作る（以前は 2〜3 回） | 起動。rack の stdlib index 17ms → 9.5ms |
| shape をまたぐ class の共有で、内容の fingerprint を同名の class が二つ目に来たときだけ取り、`Debug` 出力を chunk で hash する | 起動。rack の CPU の約 8% が fingerprint だった |
| `DslActivation::rails_mode_compat` で毎回 `BTreeSet` を作らない | method 解決ごとの固定費 |
| file ごとに外部 registry の call site を `Object` へ伝えるとき、call site を持つ class の一覧だけを見る | gitlab/app で CPU の約 3.7% だった全 class 走査 |
| `method_for_lookup_kind` の全 method 走査を interned `Sym` の比較にする | 大きな class の method 検索 |

| subject | main | 変更後 | CPU 時間 |
| --- | ---: | ---: | ---: |
| `sample` | 39ms | 27ms | 42 → 30ms |
| `rack` | 172ms | 156ms | 444 → 413ms |
| `rake` | 114ms | 95ms | 282 → 246ms |
| `typeprof/lib` | 164ms | 146ms | 471 → 438ms |
| `rubygems` | 473ms | 435ms | 1,570 → 1,421ms |
| `redmine` | 517ms | 489ms | 1,653 → 1,569ms |
| `rubygems.org` | 319ms | 294ms | 932 → 886ms |
| `mastodon` | 638ms | 619ms | 2,007 → 1,981ms |
| `gitlab/app` | 3.86s | 3.72s | 11.0 → 10.4s |

max RSS は全 subject で ±1MB 以内（11 runs で再確認）。LSP workspace scan は gitlab/app で
8.15–8.39s → 7.72–7.83s、ほかは揺れの範囲。RBS / `--coverage` / `--diagnostics` 出力は
12 subject で byte-identical（gitlab 全体の RBS は既存の行順の揺れのみ）。

試して**やめた**もの:

- stdlib index の file 走査を rayon で並列化する。stdlib index は 17ms → 9.5ms になるが、CLI では
  global pool の worker がそれぞれ RBS を読むため小さい subject の max RSS が 10〜13MB 増えた。
  1 回走査にするだけで同じ時間になり、RSS も増えない。
- Rails の model index と `schema.rb` の parse を並行に行う。gitlab/app で 10ms 程度しか縮まず、
  CLI の global pool（既定 stack）で prism の parse と再帰 visit を走らせることになるのでやめた。
- C の RBS parser と prism を `-DNDEBUG` でビルドする（rbs gem の release build は付けている）。
  差は 1〜4% で揺れと区別できなかった。

## リリース binary の PGO（2026-11-18）

gem と VSIX の binary は `scripts/build_release_pgo.sh` で PGO をかける（手順は
`docs/development.md`）。学習には rack、rake、typeprof、conference-app の RBS 出力と
diagnostics、`subject/sample` の RBS 出力を使う。学習に入れていない subject でも CPU 時間が減る。

Linux 4 core、PGO なしの `release` と交互に 11 runs（gitlab/app は 8 runs）の中央値:

| subject | CPU 時間 | wall |
| --- | ---: | ---: |
| `rack` | 422 → 387ms（-8%） | 158 → 148ms |
| `rake` | 258 → 240ms（-7%） | 101 → 96ms |
| `optcarrot` | 853 → 727ms（-15%） | 439 → 343ms |
| `typeprof/lib` | 466 → 435ms（-7%） | 156 → 149ms |
| `rubygems` | 1,560 → 1,401ms（-10%） | 477 → 425ms |
| `conference-app` | 394 → 364ms（-8%） | 168 → 155ms |
| `redmine` | 1,627 → 1,457ms（-10%） | 504 → 457ms |
| `rubygems.org` | 961 → 855ms（-11%） | 309 → 283ms |
| `mastodon` | 2,175 → 1,970ms（-9%） | 681 → 642ms |
| `gitlab/app` | 10.8 → 9.9s（-9%） | 3.90 → 3.61s |

LSP workspace scan（3 runs）は rack 358–374 → 311–342ms、mastodon 2.79–2.86 → 2.24–2.33s、
gitlab/app 8.08–8.92 → 7.18–7.42s。max RSS は inline で大きくなった binary の分だけ 1〜3% 増える
（binary 17 → 20MB）。

出力は 12 subject の RBS / `--coverage` / `--diagnostics` で byte-identical。

計測用 build だけを軽くすると profile が最適化 build と対応しなくなる。計測用 build を
codegen unit 16 にすると mastodon の CPU 削減が -12% → -3%、LTO を外すと rack・mastodon が
PGO なしより遅くなった。両方の build を codegen unit 16 にすると、tyda crate の build 時間は
計測用 307 → 111s、最適化 176s（手元 4 core）になるが、CPU 削減は gitlab/app -9% → -7%、
redmine -9% → -5% に減る。このため codegen unit 16（と LTO なし）は PR の VSIX build で
手順を確かめるときだけに使う。

tsrs（TypeScript 7 の Rust 移植）の手法のうち、ほかは次の理由で入れていない。

- fat LTO: tsrs でも命令数 -2〜3% で CPU 時間に差が出ていない。CI の base/head build が遅くなる。
- BOLT: Linux だけで -1〜4%。runner に llvm-bolt を入れる必要がある。
- arena と 32bit handle: `Type` の clone と drop は gitlab/app の CPU の約 5%、`ClassData` の
  copy-on-write 複製は約 1.5% で、表現を作り直す改修に見合わない。
- `no_thp`: 上の allocator の節を参照。

## Batch resolution の並列化と再推論の実測（2026-11-19）

Linux 4 core、gitlab/app（全体 3.05s）の `Batch` resolution 約 1.36s を段階ごとに wall と CPU で
測ると、1 thread だけで走る段階が合計約 0.55s あった。

| 段階 | wall | 変更 |
| --- | ---: | --- |
| 未解決 receiver のクラス集め（2 回） | 128 → 52ms | クラスごとに並列、結果は sorted set |
| call site の伝播先の計算 | 93 → 53ms | クラスごとに並列、owner への合流は元のクラス順（256 クラスずつ） |
| param prewarm（job の並べ替えと key） | 350 → 310ms | 安定な並列 sort、job key を一度だけ作る |
| 呼び出し側から戻り値を決める段階（2 回） | 181ms | 直列のまま |
| 引数参照から ivar を決める段階（2 回） | 92ms | 直列のまま |

直列のまま残した段階は、前のクラスの更新結果を後のクラスが読み、途中で `resolve_params` cache
（容量上限つき）に書いた値も後のクラスが使う。戻り値の読み取りは `note_return_type_read` を通らない
経路もあるため、読んだものから衝突を判定する楽観的な並列化は結果を変えうる。

結果（PGO なしの `release` 同士、9〜15 runs の中央値）: gitlab/app の wall 3.21 → 3.12s、mastodon
573 → 553ms、rubygems.org 278 → 264ms。redmine と rubygems は揺れの範囲。max RSS は gitlab/app で
+7MB（+2%）、ほかは揺れの範囲。RBS / `--coverage` / `--diagnostics` 出力は 12 subject で byte-identical。

同じ AST node の再推論も測った（1 thread）。推論全体のうち再推論は rack 73/183ms、rubygems
304/709ms、mastodon 301/909ms で、その約 9 割は前回と同じ型を返していた。ただし約 3 割はクラス本体の
後で定数を知ってから method body を推論し直すような意図した 2 回目で、残りも推論の合間に scope の
facts が書き換わる。scope は field を直接書き換える箇所が多く、同じ状態かを確実に判定できないので、
node 型の memo は入れていない。

## LSP 初回 scan の worker 数（2026-11-19）

LSP の初回 workspace scan は CLI の同じ subject より遅かった（mastodon wall 3.2s / CPU 5.2s に対して
CLI は 0.58s / 1.8s）。原因は二つで、推論の重複ではない。

- LSP は spec / test も読む（mastodon は CLI の 1,346 files に対して 3,090 files）。CPU の 57% が
  RSpec の block 推論で、入れ子の深さに対して時間はほぼ線形にしか増えない。
- 解析 worker が「論理コア数 - 2」で、4 core では 2 thread しか使っていなかった。

初回の全体 scan だけ全コアの pool を使うと、4 core で rack 360–434 → 232–267ms、mastodon
2.78–3.51 → 1.59–1.63s、gitlab/app 8.13–9.39 → 4.46–4.51s（各 3 runs）になった。

memory は次のとおり。

- 起動全体の max RSS は mastodon で変化なし（138–145MB）、gitlab/app で 279–282 → 284–293MB。
  全体のピークは scan 後の registry 構築で、scan 中のピークより高い。
- scan 中だけのピークは gitlab/app で +25〜45MB 上がる。大半は mimalloc が OS へ返す前の
  解放済みメモリで、`MIMALLOC_PURGE_DELAY=0` では +8MB だった。
- scan 後の常駐量は変わらない。保持する結果は同じで、一時 pool の thread は scan とともに終わる。

本体のファイルを spec より先に解析する案は入れていない。scan はパス順で、Rails の一般的な
構成では `app/`・`config/`・`db/`・`lib/` が `spec/`・`test/` より先に来るため、順序を変えても
本体の結果が出るまでの時間はほとんど変わらない。

## 共有 class の file ごとの作業（2026-11-19）

LSP の初回 scan を profile すると、file ごとの推論以外に、全 file で同じ class に同じ処理をしている
部分があった。gitlab 全体（4 core）での CPU 比率は次のとおり。

- 依存の収集（`finalize_deps`、約 5%）: file の registry にある全 class（merge した stdlib を含む）の
  型を走査し、戻り値型を毎回複製していた。依存 edge は 1 file 平均 85 本あり、重複を除くと 21 本になる。
- project RBS の class の merge（約 2.5%）: stdlib と違い、file ごとに method を一つずつ merge していた。

対応は次の三つ。どれも出力を変えない。

- 依存 edge を file ごとに重複なしで持つ。型は複製せずに走査する。
- 共有している class（変えずに merge したもの）は名指す symbol の一覧を class に持たせる。
  class への書き込みで捨てる。旧実装と全 file の依存集合を比べ、rack・mastodon・gitlab/app で一致した。
- project RBS の class を、まだ持たない file の registry へ merge するときは、空の registry へ merge した
  結果を宣言側に一度だけ作って共有する（stdlib の shape と同じ方法）。

`ClassData` は 272B に収めるため、まれな `hook_mixins` を cold 側へ移した。

release build、4 core、`scripts/benchmark_lsp_client.rb`（rack・mastodon は 5 runs、gitlab は 3 runs の中央値）:

| subject | scan | server CPU | server max RSS |
| --- | ---: | ---: | ---: |
| rack | 251 → 242ms | 720 → 690ms | 42.2 → 40.6MB |
| mastodon | 1587 → 1517ms | 5790 → 5410ms | 102.1 → 100.2MB |
| gitlab（`gitlab/app` を開いた root） | 4506 → 4270ms | 16810 → 15810ms | 360.2 → 353.0MB |

CLI は依存を集めないので、効くのは project RBS の merge だけになる。CPU は rack −1%、mastodon −4%、
redmine −6.5%、gitlab/app −1%。max RSS は揺れの範囲だった。

## 記録ルール

- 現在の基準を上書きし、履歴表を増やさない。
- 速度は原則 3 runs の平均、揺れが大きい指標は範囲も残す。
- memory は max RSS を残し、測定不能なら `-` とする。
- benchmark subject と build mode を必ず表に書く。
- cache、workspace state、registry、inference、LSP の変更では関係する基準を再計測する。
- byte-identical な RBS 出力と diagnostics の意味を性能改善の必須条件にする。

大きな回帰を見つけたら、原因の切り分けは benchmark output と git の一時ブランチで行い、
この文書には再現コマンドと現在の基準だけを残す。
