# Architecture

この文書はコードベースの責務分離と、解析結果が CLI / LSP / playground / test を通る経路を示す。
個別の最適化履歴や一時的な調査結果は記録しない。

## 解析の流れ

~~~text
Ruby / RBS / RBI / project files
        ↓
Prism parse + annotation / project facts
        ↓
FileAnalysisSnapshot / FileFacts
        ↓
WorkspaceState + typed dependency graph
        ↓
registry / inference / query
        ↓
RBS render / diagnostics / LSP display
~~~

CLI、LSP、MCP、WASM / playground、scenario test は入力の与え方と解決 profile が違うだけで、意味論の中心は
`WorkspaceState` と query backend を共有する。単一ファイルを完全解決して表示する入口は
`analysis::analyze_source_for_display` に集約し、LSP、playground、詳細 CLI、通常の Ruby scenario
は同じ snapshot / registry / query 経路を使う。

source method の戻り値に method 参照が残り、block receiver にも未解決 method 参照がある場合は、
receiver の解決後に該当する method body だけを backward propagation で再推論する。戻り値または
receiver 候補が ivar 参照だけなら再推論を起動しない。receiver 候補は最初の一件をインライン保持し、
重複を複製前に除外する。再推論対象の解決判定では訪問集合を再利用する。receiver が unresolved のままなら
再走査せず、block parameter も推測で具体化しない。

## 主要コンポーネント

| 層・ファイル | 責務 |
| --- | --- |
| `analysis.rs` / `parser.rs` | Prism 解析、annotation 抽出、共通 snapshot 作成、表示整形 |
| `inference/` | Ruby の式・method・receiver・block・flow・DSL の推論 |
| `inference/plugins/` | gem / framework ごとの DSL 展開。`Plugin` / `PluginManifest` を 1 plugin 1 file で登録 |
| `registry.rs` / `registry/` | class、method、constant、ivar、mixin、call site と型宣言の索引 |
| `types.rs` | `Type` と未解決参照の表現、union / generic / complexity の制御 |
| `query.rs` | snapshot と registry に対する Hover、completion、definition などの query |
| `completion.rs` | 補完位置の判定（`.`、`::`、`send(:`、receiver なしの識別子）と候補の整形。LSP と Playground で共有 |
| `workspace_state.rs` | snapshot、export fingerprint、dirty state、workspace registry の管理 |
| `dep_graph.rs` | superclass / mixin / method call など種別付き依存と差分伝播 |
| `rbs/` | inline RBS、`.rbs`、stdlib の import / lazy load / render |
| `sorbet/` | `sig`、`.rbi`、Sorbet comment の実験的な import |
| `rails/` | project 検出、schema / migration 再生 / routes / inflector、relation API 表（`relation_api.rs`）、Rails 共通情報 |
| `diagnostics.rs` | missing method、unresolved constant、argument / return type mismatch などの判定 |
| `lsp.rs` | LSP protocol、document / file cache、CodeLens、Hover、refresh |
| `mcp.rs` | stdio MCP transport、位置指定推論、明示query時の型由来説明 |
| `trace.rs` / `trace/` | `tyda trace` の実行時だけ型の由来（呼び出し箇所、ivar 代入、解決前の body、読んだ method の戻り値）を記録し、出力される宣言ごとの JSON Lines（`tyda trace`）と、それを読んで依存の木を表示する `tyda why` を提供 |
| `main.rs` | CLI 入力展開、batch projection、RBS / diagnostics の出力 |

### `inference/` の構成

`InferenceEngine`（`inference.rs`）は 1 つの struct で、メソッドは責務ごとの子モジュールに分けて
実装する。各ファイルは `use super::*;`（または `use crate::inference::*;`）と `impl InferenceEngine`
を持ち、ほかのモジュールから呼ぶメソッドだけを `pub(in crate::inference)` にする。1 つのモジュールだけが
使う型や関数はそのモジュールに置き、複数のモジュールが使うものだけを `inference.rs` に残す。各ファイルの
先頭の `//!` が責務を 1 行で示すので、読むファイルはこの表と `//!` で絞る。

| モジュール | 責務 |
| --- | --- |
| `inference.rs` | `InferenceEngine` の状態と、モジュール間で共有する小さな型 |
| `setup.rs` / `finalize.rs` | 構築と設定 / registry・file analysis snapshot への書き出し |
| `scope.rs` / `snapshot.rs` | walk が持ち回る scope / engine より長く残るファイル単位の結果と診断箇所 |
| `node_guard.rs` / `source_location.rs` | 再帰推論の深さ・fuel 上限 / offset から位置への変換 |
| `collect/` | 収集パス: top level（`top_level.rs`）、class body（`class_body.rs`）、静的なメタプログラミング、method 定義（`method_def.rs`）と summary |
| `expr/` | 式ノードの型。`infer_node.rs` はノードの種類ごとの振り分けだけを持ち、各ノードは `literals.rs`、`variable_nodes.rs`、`constant_nodes.rs`、`call_writes.rs`、`control_flow.rs` に置く |
| `expr/call/` | 呼び出し（`CallNode`）: receiver なし（`self_call.rs`）、receiver あり（`receiver_call.rs`）、core メソッドの段（`receiver_core.rs`）、block 付き / なしの段（`receiver_blocks.rs`） |
| `flow/` | 文の処理（`statements.rs`、代入文は `statement_writes.rs`）、分岐の合流、ループ、脱出、yield、rescue、代入、破壊的変更、再推論（replay） |
| `narrowing/` | 条件、`case` / `when`、パターンマッチ、`is_a?`、self fact による絞り込み |
| `calls/` | 呼び出しの解決: method lookup、未解決 receiver、overload、RBS の block 付き呼び出し、`super`、symbol proc、method object |
| `builtins/` | core library メソッドの精密な結果（Array / Hash / String リテラル / Regexp / Set / Enumerator / Active Support） |
| `rbs_types/` | RBS 型の型変数置換、構造一致、subtype 関係、interface 充足 |
| `constants.rs` / `variables.rs` / `class_loading.rs` / `refinements.rs` / `annotations.rs` / `hover_snapshots.rs` | 定数解決 / 変数 / class の遅延ロード / refinement / inline 注釈 / hover 記録 |

#### 変更の置き場所（逆引き）

| 変えたいこと | 見るところ |
| --- | --- |
| 特定のノード（`if`、`x ||= 1`、`@a`、定数など）の型 | `expr/infer_node.rs` の振り分けから該当メソッドへ。scope を更新する文としての扱いは `flow/statements.rs` と `flow/statement_writes.rs` |
| explicit receiver の core メソッドの結果（`Array#zip`、`Hash#fetch`、`Struct.new` など） | `expr/call/receiver_core.rs` または `receiver_blocks.rs` の段に呼び出しを 1 つ足し、実装は `builtins/` の該当ファイルに置く |
| receiver なしの呼び出し（`define_method`、`send`、Kernel メソッド） | `expr/call/self_call.rs` |
| メソッド探索・overload の選択・未解決 receiver の遅延 | `calls/method_lookup.rs`、`calls/overloads.rs`、`calls/receiver_resolution.rs`、`calls/receiver_refs.rs` |
| block の引数型・戻り値（RBS 経由） | `calls/block_generic.rs`、`calls/block_param_refinement.rs`、`flow/block_params.rs` |
| 条件による絞り込み | `narrowing/conditions.rs`（入口）、種類ごとに `equality.rs` / `predicates.rs` / `kind_of.rs` / `patterns.rs` |
| 分岐・ループの合流、到達しない文 | `flow/merge.rs`、`flow/loops.rs`、`flow/exits.rs` |
| class body・method 定義の収集 | `collect/class_body.rs`、`collect/method_def.rs`、メタプログラミングは `collect/static_definitions.rs` |
| 再推論（replay、backward propagation） | `flow/replay.rs` |
| gem / framework の DSL | `plugins/`（core には入れない） |

explicit receiver の呼び出しは `expr/call/receiver_call.rs` の `infer_receiver_call` が段を順に試す。
各段は `ReceiverCall`（receiver の型、safe navigation、scope）を受け取り、結果が決まれば `Some` を
返す。一般の dispatch より前の段（override、静的な reflection、core メソッド）は結果に引数を一部しか
使わないことがあるので、その間に推論した引数の式を記録し、段が結果を返したら残りの引数を 1 回だけ推論する
（Ruby は引数をすべて評価するので、中の呼び出しも call site と診断を持つ）。引数の式は位置引数、splat の
中身、keyword の key と value、`&expr` の block 引数を指す。段より前に結果を返す経路も引数を推論してから
返す。receiver が終了する（`Bot`）呼び出しの引数は評価されないので推論しない。receiver なしの呼び出しは
`self_call.rs` の `infer_receiverless_call` が `SelfCall` を使って同様に段を試す。新しい特殊ケースは
該当する段に呼び出しを 1 つ足し、実装は `builtins/` や `calls/` などの該当モジュールに置く。

Sorbet `sig { ... }` のブロック本体は型 DSL として扱い、通常コードとして推論しない。ブロック内の
`returns` / `void` / `params` を enclosing class のメソッド呼び出しとして診断しない（実行時の
self は `T::Private::Methods::DeclBuilder` であるため）。
`sig` は `src/sorbet/sig.rs` で rbs-inline と同じ `#:` method type に変換し、以降は rbs-inline と
同じ経路で登録する。Sorbet は sig param を def と同じ順序で書くため、def の `&blk` と同じ位置の
`T.proc` / `T.nilable(T.proc)` param を RBS の block 節（`{ }` / `?{ }`）へ移す。

## Semantic backend

### `WorkspaceState`

ファイルごとの `FileAnalysisSnapshot`、export fingerprint、依存 edge、workspace registry を
保持する。export が変わらない body-only edit は依存先を再計算せず、変更した symbol から
reverse edge へ dirty を伝播する。

依存 edge は集合として扱うので、ファイルごとに重複を除いて持つ。ファイルの依存は registry の
各 class が型や継承で名指す symbol から作る。他の registry と共有している class（stdlib や外部
RBS から merge したまま変えていないもの）は名指す symbol の一覧を class に持たせて使い回す。
class への書き込みはこの一覧を捨てる（`registry/class_deps.rs`）。

解決 profile は次の二つだけに分ける。

- `Batch`: CLI の一括解析。targets と context をまとめて projection し、決定的に render する。
- `Interactive`: LSP の長寿命 workspace。open file の最新 snapshot と dirty state を使い、必要な
  query だけを再評価する。

scenario test は小さな workspace を case ごとに作り、同じ backend の projection を検証する。
表示用の hover / definition 索引は意味解析後の一時 registry で収集し、遅延ロードした外部型や
探索用の事実が意味解析結果へ混ざらないようにする。入口ごとに別の型解決を追加しない。

### 知識源の合成

Ruby source、RBS、RBI、schema、plugin の知識は同じ registry に合成する。優先順位は
「実体のある source / 宣言を保ち、未解決の空 stub で権威ある定義を隠さない」ことを基本とする。
メソッドの型情報を選択するときは、inline RBS comment（`#:`）、Sorbet `sig`、`.rbs`、`.rbi`、
Ruby code inference の順に優先する。これは query / projection の型情報選択であり、Ruby の定義・参照から
作る依存 graph の優先順ではない。合成規則を変更したときは、該当する registry unit test と scenario を
同じ変更で更新する。

ユーザー定義クラスでも superclass が未設定なら、外部宣言の superclass を暗黙の継承として補完する。
Ruby source に明示された `class X < Y` は外部宣言で上書きしない。

framework DSL は library-scoped に有効化し、plugin のフックは `PluginCx` を通す。source / RBS に定義が
ない framework method の戻り値は plugin の `synthetic_method_return` が受け手と名前から返す。gem の生成 RBS に
多い `untyped` / `untyped | X` の戻り値は値について何も言わないため、定義がない場合と同じく plugin の型を使う
（Active Record の relation method など）。引数の型に
依存するものは `call_return_method_names` で名前を宣言し、`synthetic_call_return` が引数の型を受け取る。
宣言された名前の呼び出しだけが追加の引数推論を行うため、他の呼び出しの費用は hash lookup 1 回に留まる。
plugin の戻り値が指す framework class（`ActiveSupport::HashWithIndifferentAccess[K, V] < Hash[K, V]` など）は
plugin が `class_declarations` に RBS として持ち、project / gem の RBS に宣言がない場合だけ、その class を
初めて解決するときに読み込む。継承した method は通常の RBS dispatch で解決する。個別 repository の
runtime DSL 登録を解析コアへ持ち込まず、動的な API は外部 RBS / RBI を入力する。block の `self` を
runtime semantics から補う必要がある場合も plugin の block-self hook を通し、source / RBS に明示された
self を優先して、未解決時だけ plugin の補完を適用する。

### Ruby の ancestor order

`ClassData.mixins` は merge と render の決定性を保つため、ソース上の適用順で保持する。
Ruby の method lookup ではその配列を mixin 種別ごとに後ろから探索し、後から適用した
`include` / `prepend` / `extend` を先に解決する。`extend` はクラスオブジェクト側だけに
現れ、インスタンス側の `ancestors` には含めない。

`super` はこの順序で現在の定義の次にある定義を解決する。module の `super` は受け手で変わるため、
同じ解析単位で mixin するクラスごとに次の定義を求め、戻り値と block 型を join する。module が
includer より先に定義されていても、本体を再推論して解決する。implicit `super` の `*rest` と `**rest`
は caller の位置・keyword に展開し、bare `super` の既定値には束縛済みの値、自身と後続の optional には
`nil`、後続 keyword には caller が渡した値だけを渡す。別ファイルの includer は対象外。

module の instance method の `self.class` も受け手で変わる。推論は module 名を持つ遅延参照
（`Type::module_self_class`）を残し、解決する文脈の class で読む（`registry/module_self_class.rs`）。
module を祖先に持つ class の文脈では `singleton(その class)`、module 自身の文脈では mixin する class の
union（module が include する側なら、その module を mixin する class だけ）、mixin する class がなければ
`Class` になる。mixin する class は includer index から読むため、index がない推論の途中では束縛しない。
全体解決は module の method の戻り値を参照のまま保ち、表示と receiver 経由の解決が受け手の class で
本体を読み直す。module の receiver なしの呼び出しは、module だけで答えが決まらないときに受け手の class
から解決し直す。遅延参照は引数を持たないので、どの class でも同じ答えになる呼び出しは推論の時点で
答える。module が include 先に持ち込む class method（concern の `class_methods`）は receiver を module の
class object として、`Class` 自体が宣言する method（`self.class.name`）は receiver を `Class` として推論する。
引数に渡した `self.class` は、call site の引数型を解決するときに mixin する class の union として読む。既定値が
`self.class` の parameter は、既定値で本体を読み直す replay でもその参照のまま束縛する。

module の self call を include する class から解決するのは、その class だけが本体を実行すると言える場合に限る。
Rails は view helper module（`rails/view_helpers.rs`）をプログラムに現れない view に mixin するので、view 自身が
答える method（`render`）は include する class から解決しない。registry はこの規則を Rails mode の flag で持ち、
engine が動かない遅延解決でも同じ答えにする。

呼び出し引数と source parameter の束縛は `registry/argument_binding.rs` に集約する。method
（`super` / local singleton method / refinement）と Proc / lambda リテラルの呼び出しは同じ規則で
required → optional → rest → post の順に位置引数を割り当て、未指定の optional / keyword は既定値、
keyword を受けない callable へ渡した keyword は末尾の Hash 引数にする。違いは `ArgumentRules` だけで、
method は全 call site を要約するので値を widen し、rest は要素型にする。リテラルは呼び出しごとに解決するので
値を保ち、rest は Tuple、`**rest` は record にする。keyword を受けない callable では keyword は常に末尾の
Hash になり、rest があれば rest に入る。proc は positional slot（rest 以外）が2つ以上、または rest と別の
positional を持つ場合（`|a, *b|`、`|a,|`）だけ単一の配列引数を展開し、長さ不明の配列では各 slot を
`要素 | nil` にする。不足した必須引数は `nil`、lambda は arity を厳密に扱う。`Type::Proc` は `Box<ProcType>`
で、位置引数の型（不明なら `untyped`、数が arity）、戻り値、種類（Proc / Method / UnboundMethod）を持つ（`Type` の大きさは増やさない）。リテラルの proc は
解析ごとの nonce と開始 offset を詰めた `ProcLiteralId`（u64、文字列を作らない）も持ち（等価性・hash では
無視し、同じ構造の Proc は union でまとまる）、parameter 情報と外側 local への代入はファイル単位の engine が持つ
side table（`ProcSignature`）に置く。表は engine と一緒に破棄され、再推論は同じ entry を置き換える。別の解析の
id は一致しないので、registry 経由で届いた古い Proc は通常の `ParamRef` 代入に戻る。本体は
`ParamRef` / `KeywordParamRef` のまま推論して呼び出し時に代入する。lambda の `return` / `break` は lambda の値になる。
本体が外側 local に代入する場合、定義したメソッド内の呼び出しで束縛した型を保持し、その文の後に外側 local へ
join する（引数の推論は呼び出し 1 回分だけ）。

静的に解決できる mixin edge には、Ruby が実行時に呼ぶ `included` / `extended` /
`prepended` callback の call site も対応付ける。callback の第一引数には mixin の適用先を
`singleton(...)` として渡し、既存の call site ベースの引数型推論で同じ hook の複数の適用先を
union にまとめる。適用先や hook の定義を解決できない場合は、推測で補わず `untyped` に縮退する。

splat の展開（`[*x]`、`Kernel#Array`、`push(*x)`、呼び出しの `*x`）は `types::splat` の
一つの規則で表し、`to_a` の参照だけを呼び出し側が与える。値が `to_a` を持つか、持たないと言えるかは
推論と遅延解決のどちらも `TypeRegistry::splat_to_a_response` で決め、推論中は先に class と祖先を
読み込み、戻り値だけを型引数付きで引く。parameter など後で分かる部分を含む展開は要素数を確定せず `Array[SplatRef]` とし、要素型だけを
遅延参照として残す。値は Array のまま後続の呼び出しや `<<` に渡り、各遅延解決 pass が中身を解決してから
同じ規則で要素型を求める。最後まで解決できない部分は `untyped` の要素として表示する。call site は要素数が分からない splat の位置を
`open_splat` に持ち、parameter への束縛は arity が合う要素数ごとに行って union にする。
引数の型に `untyped` の腕があれば、その引数は単独の `untyped` と同じく parameter の型の手掛かりにしない
（`nil` の腕は残し、他の call site の型に `nil` を足す）。

親クラス本体の `self` 呼び出し（call site の `self_call`）は Ruby では実行時の class へ dispatch する。
call site は記録した class にだけ置き、method の parameter を集めるときに superclass chain の
`self_call` も読む（`ancestor_self_call_sites`）。複製しないので、call site の数はサブクラス数に比例しない。
定義がないか本体が返らない method への `self` 呼び出しがある場合は、parameter 解決の後に subclass
参照の解決をもう一度行い、サブクラスの戻り値を親の呼び出しへ反映する。

静的に class / module、mixin、superclass の全 edge を確認でき、かつ上限内に収まる
`Module#ancestors` だけは探索順の `Tuple` として返す。未解決 edge、循環、深すぎる chain
では `Array[Module]` へ縮退し、推測した順序を型として固定しない。

### 外部型

stdlib RBS と project の RBS / RBI は必要な file / class を lazy に読み込む。起動時の stdlib の
index は、各 RBS file の行を一度だけ走査して top-level の宣言と定数を集める。parse 結果は
共有可能な形に変換し、file 固有の推論状態と混ぜない。stdlib の file が別 file の型 alias に
依存するときは、依存先ごとに参照先の path と alias 定義を一度だけ読んで共有する。外部定義の
変更は LSP の reload で関連 cache を無効化する。

registry の class は copy-on-write で共有し、書き込むときだけ複製する（`registry/class_table.rs`）。
stdlib の shape は、各 class を空の registry へ merge した結果を一度だけ作って持ち、その class をまだ
持たない registry への merge はそれを共有する。同じ内容の class は shape をまたいで一つにまとめる
（内容を比べるのは同名の class が二つ目に来たときだけ）。registry がその class を変えずに持っている
ところへ同じ宣言を merge し直しても内容が変わらない場合は merge を省く（変わらないことは class ごとに
最初の merge し直しで確かめる）。project の RBS（Rails の model 型など）の class も、まだ持たない
file 単位の registry へ merge するときは、空の registry へ merge した結果を宣言側に一度だけ作って共有する。

file 単位の engine は class を使うたびに、その祖先の宣言が読み込まれているかを確かめる。registry の
class table は、どの class が変わっても新しい世代になる。engine は
class を何も変えなかった祖先の走査と、class だけを読む祖先の問い合わせ（plugin の継承・mixin
判定）の答えを、同じ世代の間だけ再利用する。call site の追加は class の形を変えないので世代を進めない。
class table は call site を持つ class の一覧を次の書き込み（call site を含む）まで持ち、file ごとに
外部 registry の call site を `Object` へ伝える処理は全 class ではなくこの一覧だけを見る。

call site の代入で初めて判明する receiver（`@v = x.to_s` の `x` が別ファイルの呼び出しから
`String` になる場合など）は file 単位の解析では読み込めない。batch 解決は未解決の参照が
必要とする class の宣言を読み込み、増えなくなるまで解決し直す。引数を持たない遅延参照では
overload を選べないので、戻り型が一致する RBS overload だけを採用し、一致しなければ `untyped`
のままにする。

## CLI batch

通常の RBS 出力は指定された Ruby ファイルを解析する。`--diagnostics` では診断対象と
workspace context を分ける。

1. **targets**: CLI 引数から展開したファイル。診断と詳細 snapshot を保持する。
2. **context**: targets 外の Ruby ファイル。定義・superclass・mixin・定数などの骨格だけを読む。
3. ファイルを並列に解析し、`workspace_state::BatchProjectionBuilder` が解析の終わったファイルから
   ファイル順に registry へ merge する（`ordered_parallel::for_each_ordered`）。worker は merge を
   待たずに次のファイルへ進み、解析中または merge 待ちのファイル数を一定数に抑えるので、全ファイルの
   snapshot を同時に保持しない。`Batch` resolution は全ファイル投入後に一度だけ行う。
4. RBS 出力ではソースもファイルごとに読み、merge 後に破棄する。preload の並列読み込みは
   DSL 検出と、名前空間の下に宣言された class / module 名（`module Core; class Ctx` の `Core::Ctx`）の
   収集だけを行い本文を残さない。ファイル単位の解析は、他のファイルの宣言を読まずにこの名前で
   `Ctx` を lexical scope から `Core::Ctx` と解決する。中身は従来どおり遅延参照のまま merge 後に解決する。
   同じ走査で、class 本体の呼び出しが列の reader を置き換えうる名前（`serialize :settings`、
   `mount_uploader :avatar`、同じファイルでメソッドを定義する呼び出しを本体に持つソースのマクロ）も集め、
   schema の列名に絞って `SourceDeclarations` に記録する（`analysis::AccessorOverrides`）。基準は
   model 自身のファイルの読みで、そこと同じ型に行き着く名前だけを数える。`def` と `alias` は数えない
   （model のファイルでは多くの `def` が列の reader を置き換えず、遅延参照は引数や block 引数を保てない）。
   concern や別ファイルで定義したマクロも、model のファイルからは見えないので数えない。`alias_attribute`
   は新しい名前だけ、`store_accessor` は store 以外の key だけを数え、`delegate` は定義する名前
   （`prefix: true` ならリテラルの `to:` を前に付けた名前、`prefix:` がリテラルならその名前を付けた名前、
   それ以外の `prefix:` なら何も数えない。続く行の引数も読む）を数え、`validates` や callback、`scope`
   など属性を読むだけの呼び出し、writer、述語も数えない。ほかのファイルの解析は
   その model を読み込むときに、自分のファイルに class 本体がなければ該当する生成 accessor を外し、
   読み取りを別ファイルのメソッドと同じ遅延参照にする（`InferenceEngine::forget_column_accessors_replaced_elsewhere`）。
   外すと祖先の同名メソッド（`Kernel#display`）が見えてしまう accessor は残す。instance メソッドの
   receiver なし呼び出しは、instance にないメソッドを class object のメソッド（`Module#name`）で答えず、
   遅延参照にする（`TypeRegistry::method_only_on_class_object`。module は class に extend されうるので除く）。
   merge 後は置き換えた側の戻り値を読み、それが `untyped` なら model 自身のファイルと同じく列の型を読む
   （`TypeRegistry::column_type_under_untyped_override`）。遅延した読みを返す self 呼び出しは、
   projection（`stat&.prefs || {}`）や委譲先の association（`delegate :level, to: :feature`）を通しても
   遅延参照のまま merge を待つ（`InferenceEngine::source_method_return_waits_on_later_definition`）。
   特異メソッドが
   このファイルで値の分からない class instance variable を `<<` などで書き換えた場合は、配列とは限らないので
   その変更を class に保留し（`pending_singleton_ivar_appends`）、merge 後の解決の最初に、ivar が配列か
   tuple を持つときだけ任意長の配列へ広げる（`TypeRegistry::apply_pending_ivar_appends`）。同じファイルで後から
   その ivar に書き込んだ場合（`@hooks = []` が特異メソッドより下にある）は、その時点で同じ規則を当てる。`--diagnostics` は message 生成が target の本文を再度
   使うため、targets のソースだけ保持する。
5. diagnostics は targets にだけ出力する。
6. RBS / coverage 出力の `Batch` resolution は、call site をそろえた後・戻り値を解決する前に
   一度止まる。ファイル単位の解析は呼び出し側の型を知らないため、parameter 由来の receiver への
   引数付き・block 付きの呼び出し（`xs.map { |x| x + 1 }`、`a + b`）は引数と block を持たない
   参照として残る。そうした method（`ParamDependentBody`）だけを、全呼び出し側から合わせた引数型で
   compact engine により再推論し、戻り値と block の契約を差し替えてから戻り値の解決を続ける。
   engine の文脈は最初の解析と同じ外部 RBS で、ほかのファイルの定義は従来どおり参照として残り
   merge 済み registry が解決する。型の決まらない引数と、workspace のクラスを含む引数は parameter 参照
   のまま渡す（再推論の文脈は workspace のソースを読まないため）。再推論の戻り値が `untyped` を含み、
   最初の解析の戻り値が含まない場合は最初の解析を残す。ただし最初の解析の戻り値が merge 済み registry でも
   `untyped` のまま（union なら、再推論の戻り値にない member がすべて `untyped`）なら、`untyped` を含む
   再推論の戻り値（`Array[Proc]`、`Array[Proc]?`）を使う。再推論はそうした method を含むファイルだけを読み直す。
   別ファイルで宣言されたクラスへの引数も block もない呼び出し（`Javascript.constants`）は、このファイルで
   `Module` や `Object` など全クラス共通の祖先のメソッドしか見つからなくても即決せず参照として残し、merge 済み registry で解決する。クラス自身の RBS が宣言する祖先（`extend Enumerable`）のメソッドはそのまま使う。
   別ファイルのメソッドに由来する遅延参照（`ctx.get(2)` の `ctx`、`Ctx.make.get(2)`）への引数付き・
   block 付きの呼び出しも同じく引数を失うので、その受け手と呼んだ method を記録する。記録するのは、
   型の分かる引数（literal、定数、型の分かる local）か literal の block を持ち、結果が戻り値に届く
   （`untyped` になった呼び出しは戻り値が `untyped` を含む、参照のまま残った呼び出しはその参照が戻り値に
   残る）呼び出しだけである。merge 済み registry で受け手が型に決まり（型引数が分からなくても、
   `Array[Proc]` のように未解決の参照を含まずクラスが決まればよい）、かつ呼び出しが `untyped` に
   なったか呼び先の戻り値が引数・block・型引数に依存する場合だけ再推論する。この再推論の走査では、
   そのファイルが宣言していないクラスを merge 済み registry から読み込む（ファイル自身のクラスは最初の
   解析と同じ文脈のまま）。再推論の要求を計算する間は registry が変わらないので、worker ごとに解決の
   memo を保つ。
   型に決まった受け手のクラスに呼んだ method が見つからないときは、そのクラスの宣言がまだ読み込まれて
   いない可能性がある（`Counter.count + 4` の `Integer` は、どのファイルも受け手として名指ししていなければ
   merge 済み registry にない）。そうした受け手のクラスと祖先の stdlib 宣言を読み込み、該当するファイルの
   要求だけを計算し直す。宣言を merge した後は owner の検索 memo をすべて捨てる。「見つからない」という
   結果を残すと、後から読み込んだ宣言が解決に反映されない。
7. `Batch` resolution のうち registry を読むだけの段階（未解決 receiver のクラス集め、call site を
   method の所有者へ伝える先の計算）はクラスごとに並列に計算し、書き込みは元のクラス順で行う。
   前のクラスの更新を読む段階（呼び出し側から戻り値や ivar を決める段階）と、そこで使う
   `resolve_params` cache は処理順が結果に効くので直列のまま残す。

この分離で、診断のために workspace 全体の詳細 body / call site を常駐させない。

## LSP

`lsp.rs` は protocol と表示を担当し、意味論は `query.rs` / `WorkspaceState` を使う。

- `initialize`、TCP 起動、full / incremental `didChange`、watched file 更新を受け付ける。
- Hover、CodeLens、definition、typeDefinition、completion、diagnostics は共通の query 経路を使う。
- open document は `didOpen` / `didChange` で snapshot を更新し、request 時に全ファイルを読み直さない。
- 初回 workspace scan が終わるまで、未確定の missing method / constant を早期に報告しない。
- 解析 worker は UI / tokio の余裕を残して「論理コア数 - 2」（ハイブリッド CPU は P コア数 - 1、
  最小 2）にする。ただし初回の全体 scan（workspace をまだ読み終えていない scan）だけは、editor が
  結果を待っているので全コアの pool を作り、scan の終わりに捨てる。`TYDA_LSP_ANALYSIS_THREADS` を
  指定したときはどちらもその数にする。結果はファイル順に merge するので worker 数に依存しない。
- refresh は変更をまとめ、保存されていない入力でも CodeLens / Hover が最新 snapshot を見る。
- `didChange` の diagnostics 発行は debounce する（CodeLens refresh の 75ms と同じ形。document
  ごとの generation を持ち、新しい change が来た時点で pending を捨てる）。`didOpen` と scan 完了
  後の再発行は即時。facts 更新（`start_document_cache_update_if_needed`）は非同期で即時に走る。

method hover の signature は、scan で保存した receiver / result 型を起点に、呼び出し位置に対応する
引数型（splat / forwarding / `**kwargs` は確定部分だけ）と block の有無・shape で RBS overload を
絞り込む。method の generic は引数、block の戻り値、呼び出し結果を RBS 型構造に沿って再帰的に
unify し、`Array` / `Hash` / tuple / record / union / intersection などのネストした型引数も具体化
する。class の型変数には receiver の推論型をそのまま使い、literal も広げない。そのため戻り値と
block の入力型は、CLI / CodeLens の RBS や block parameter の hover と同じ精度になる
（`[1].sort` は `() -> Array[1]`）。
hover 本文には具体化した signature だけを出す。receiver の型引数や解決済みの method 型引数は
signature に代入済みなので別に表示しない。receiver の型引数は MCP の `type_parameters` として
構造化データで返す。引数で 1 つの overload に絞れたときは、戻り値に呼び出しの推論結果を使う
（`[1, "a"].first` は宣言の `1 | "a"` でなく CLI と同じ `1`）。
hover 専用の block shape 絞り込みと implicit-self の追加 generic block 解決は、hover snapshot を記録する
`Record` profile だけで有効にする。既存の receiver 付き block 推論は通常解析にも必要なため維持し、
表示用の推論を広げても、CLI batch / coverage の facts-only profile の RBS 結果と基準値を変えない。
RBS の block 付き呼び出しは、宣言の型なしと型ありの 2 回 block を走査する。ネストした呼び出しは外側の走査と
同じ種類だけを行い、走査回数がネストの深さに対して指数的に増えないようにする。同じ範囲の hover snapshot は
最初のものを使うが、値の型や method 呼び出しの receiver 型に `untyped` を含むものは、後の走査で型が付いた
snapshot に置き換える（block 内の `n.to_s` や `n * 2` も型あり走査の結果を表示する）。置き換える前の呼び出し
snapshot は `first_walk_call_snapshots` に残し、`missing_method` 診断はそちらで判定する。block 内の推論には
`reduce` の累積値などまだ粗い部分があり、hover の改善で診断を変えない（誤検出を増やさない）ためである。
`proc` / `lambda` の block 引数は、型なし走査でも `untyped` として束縛する（未束縛のまま `nil` にしない）。
block 引数は形によらず必ず束縛する（`bind_call_block_params`）。位置引数（番号付き引数 `_1`、`it`、分解、省略可能、`*rest` を含む）は
yield された型を受け取り、yield に現れない keyword 引数は既定値の型、`**opts` は `Hash[Symbol, untyped]`、`&blk` は `untyped` になる。
yield の内容が不明な block は 2 通りに分ける。受け手がまだ分からない block では、すべての引数を `untyped`、`*rest` を
`Array[untyped]` とする（`bind_unknown_block_params`）。受け手が分かった後の walk が本当の型を束縛するので、この walk は引数の
証拠を残さない。定義を待つ block（受け手のない呼び出しで yield が分からないもの、受け手の class 名は分かるがそのメソッドの定義が
まだ見えないもの）では、引数を「その呼び出しが block に与える値」への遅延参照 `Type::BlockYieldRef` として束縛する
（`bind_block_params_to_yield`）。引数が 1 つなら最初の yield 値、それ以外は yield 値を block の規則で分解した各位置への参照になる。
`*rest` は値の数も分からないので `Array[untyped]` とする。この参照は統合後の registry が定義側の yield
（`source_method_yield_types`。block を渡す先の yield も辿る）から解決するので、CLI のファイル単位推論でも別ファイルのメソッドの
block 引数に型が付き、block 内の代入や呼び出しの引数にも届く。答える定義がない参照は、走査が `untyped` を束縛した場合と同じに読む
（`without_unanswered_block_yields`）。受け手のない呼び出しでは各位置への参照が残り、渡した先の引数は他の呼び出しの型に狭まらず
`untyped` のまま残る。受け手のある呼び出しでは引数の証拠にならない。この読み替えを正確にするため、参照を含む引数の call site は
要約にまとめない。block の値を待つ型を key にした record の添字（`PLACEHOLDERS[arg]`）は、どの field も指しうるので、
全 field の値と `nil` の union を返す。block の戻り値に参照が残る call site は、メソッドの block の戻り型を作るときに
registry が確定した型へ読み替え、確定できない部分は `untyped` として読む（`block_return_evidence`）。本体を読み直して同じ
call site を記録するとき、block の値をまだ待つ記録は前の記録を置き換えない（`drop_superseded_block_call_sites`）。
block の値を返す呼び出し（`def use = Helper.run { ... }`）の戻り値は、定義が別ファイルにある呼び出しとして記録し、
統合後の本体の再推論（`replay_param_dependent_bodies`）で型を付ける。再推論は workspace から class と一緒に block の契約も読み込む。
参照は呼び出しの引数を持たないので、block の値への引数付きの呼び出し（`line.split(",")`）は参照のままでは解決できない。
そこで、block の値を待つ型を call site や ivar 代入に記録したメソッド本体は、その記録をソース上の位置（呼び出しや代入の span）と
一緒に `ParamDependentBody` に残す（`note_body_fact`、`BodyFact`）。統合後にその block の値が解決できれば本体を再推論し、
再推論が同じ位置に記録した call site と ivar 代入を受け取って、初回の記録を書き換える（`replace_block_value_facts`）。
書き換えるのは block の値を待っていた部分（引数、keyword、block の戻り値、ivar の型）だけで、再推論が確定した型
（`untyped` を含まない具体的な型）を出した場合に限る。再推論は自分のファイルを統合後の registry より少ない情報で読むので、
待っていなかった部分と、再推論が確定できなかった部分は初回の記録を残す。再推論しない本体の block の契約は、統合後の registry
から読む（`replay_skipped_body_block_meta`）。ファイル単位の引数解決（`resolve_parameter_references_from_calls`）は、
そのファイルで答えの出ない block の値を受け取るメソッドの引数参照を確定させず、統合後の解決に任せる。
`--coverage` の参照箇所も同じ規則で判定し直す。初回の走査は block の値を待つ参照箇所を span 付きで残し
（`CoverageFile::waiting_sites`）、再推論は本体の参照箇所を記録し直す（`ReplayedSites`）。同じ span の箇所に再推論が
型を付けた場合だけ `typed` に数え、それ以外の箇所は統合後の registry で遅延参照を解決する通常の判定のままにする。
`&block` で受けた block を receiver 付きの呼び出しへそのまま渡すメソッド（`File.open(path, &block)`）は、渡した先が block に
与える値を yield したものとして扱う（本体の事前走査の `forwarded_block_yield_types`）。渡した先の block の型は、literal の
block と同じ規則（RBS の block シグネチャ、組み込みの反復規則、ソースのメソッドの yield）で求める。渡すだけでは block は
必須にならない。名前しか分からない class（宣言のない gem の定数）はそのメソッドを自分で定義しているかもしれないので、
block の型を決めない。receiver のない呼び出しへ渡す場合は、従来どおり渡した先のメソッドを名前で記録して後で解決する。
受け手が `untyped` や遅延参照（`Marshal.load(s)` のように後で解決する呼び出し）の block 付き呼び出しは、
値の推論で block に入らない。それが文になっている呼び出しの連鎖の途中（`x.then { }.tap { |a| a.y }.tap { }`）や
引数の中（`update(names: x.reject { |a| a.y })`）にある場合は、文の走査がその呼び出しを文と同じように 1 回走査する。
外側の呼び出しから順に入り、内側の block や lambda はそれぞれの走査に任せる。代入の右辺や条件など、
文になっている呼び出しの外にあるものはまだ走査しない（`docs/roadmap.md`）。受け手が後で決まると呼び出し元の型で再走査するが、
coverage は hover と同じく型の付いた走査の結果を数えるので、重なっても悪いほうにならない。
引数なしの self 呼び出しへの nil ガードは、後続の文が self facts を無効化するまで同じ呼び出しに効く。定義が後方にある
メソッドも遅延参照のまま絞り込む。`x` と `self.x` は同じ subject で、片方のガードはもう片方の読み出しにも効き、
どちらへの書き込みも両方の fact を消す。括弧で囲んだ条件（`(a && b) ? ... : ...`）も括弧なしと同じく絞る。
`def` で上書きしていない Active Record の column reader は self に書かない pure reader として扱う。
`self.x = v` を生成 writer（`attr_writer` / `attr_accessor`、`def` で上書きしていない column writer）で書くと、
対になる生成 reader の `x` / `self.x` は、self facts が消えるまで代入した値の型を読む（ガードの fact と同じ扱い）。
column では、値のうち列の型に合わない部分（`Date` 列への `String` など、Active Record が cast する値）は列の型
（値が nil でなければ nil なし）として読む。`untyped` の値は `untyped`、nil になりうる値は nil を残す。
`def` で書いた writer / reader、型を宣言した `attribute`、DSL が置き換えた列、列の accessor を上書きする mixin
（Active Record の生成 accessor は後から include した module に上書きされる）は対象外。module の本体では、
include しているすべての class が生成の対を持つときだけ fact を作る。mixin の定義はその時点で見える registry から読む。
多重代入（`self.a, self.b = 1, 2`）と `self.x ||= v` / `self.x += 1` はまだ fact を作らない。
メソッドの戻り値から決めた fact（戻り値が `untyped` なら遅延参照の projection）は、読み出しのたびにその呼び出し自身が
推論した型へ同じ絞り込みをかけ直す。ガードがあっても、ガードなしの同じ呼び出しより弱い型にはならない。
`x&.m` の真側は、遅延参照の subject でも非 nil の projection で絞るので、呼び出し自身の型が nil を含んでも nil は戻らない
（引数参照は ivar への代入で projection の呼び出し元型が届かないため、そのまま残す）。

self facts（ivar と引数なし self 呼び出しの絞り込み）は、ivar に書く可能性のある文で終わる
（`inference/self_effects.rs`）。文の ivar 代入と、self 呼び出しの呼び先が書く ivar を見る。呼び先は
class body に入った時点でその body の `def` を構文で要約し、self 呼び出しを推移的にたどる（後方で定義する
メソッドも見える）。別の受け手への呼び出しは self の ivar に届かないので、渡した block の本体だけを見る。
block には self facts をそのまま持ち込むが、block 本体が書く ivar の facts は block の外でも中でも消える
（block は繰り返し呼ばれうるため）。要約のない呼び先（RBS、DSL、別ファイル）や `super`、`&blk` は
何でも書くとみなす。どれかの ivar への書き込みは self 呼び出しの facts もすべて消す。
呼び先の本体が最上位で ivar に nil にならない値（リテラル、`Const.new`）を代入し、その前に `return` がなく、
後の文（呼び出す self メソッドを含む）がその ivar に書かない場合、block を渡さないその self 呼び出しの後は
ivar を非 nil の fact にする（`create_account if @account.nil?` の後の `@account`）。
引数型と block の戻り値は既存の scan site を共有して hover snapshot に複製せず、scan で得た戻り値を
再計算しないため、通常の hover は候補数と型構造に比例する bounded な query になる。候補を一意に
確定できない場合は情報を捨てず、元の overload 群を表示する。Playground は Ruby / RBS の編集ごとに
新しい registry を構築するため、ユーザーが入力した RBS の alias / generic / overload も次の hover に
反映される。

TypeProf VSCode 拡張との互換性は protocol boundary に限る。推論結果の parity 表は維持しない。

## MCP

`mcp.rs` は MCP stdio transport の境界を担当し、`analysis` の query API を呼んで位置指定の型情報と
説明を返す。`explain_type_at_position` は hover snapshot、引数検査site、method return siteを使い、
同一source内の呼び出し元、宣言元、本体の戻り値と呼び出しを明示query時だけ組み立てる。
通常のCLI/LSP解析には追加の由来記録を行わない。MCPはtool callerが渡したRuby sourceと同梱stdlib RBS
だけを使い、workspaceのファイル走査やproject固有RBSの読み込みはしない。project全体の由来は、callerが
`trace_path`で渡した`tyda trace`の出力から、問い合わせたメソッドと依存先のレコードを返す。詳細は [mcp.md](mcp.md) を参照する。

## Trace

`tyda trace` は `trace::enable` で process 全体の記録を有効にする。記録箇所は次の 4 つで、
どれも最初に `trace::enabled()`（relaxed atomic の読み取り）を確認するため、指定しない実行では
追加の状態も計算も持たない。

1. 文と method 呼び出しの推論開始時に、file・行・囲む method を thread-local の site に積む
2. `TypeRegistry::add_call_site` / `add_ivar_type` と singleton ivar の記録で、その site を証拠として残す。
   registry の merge 中は site がないため記録しない
3. `apply_cli_resolution` の開始時に source method の未解決の戻り値型（`body`）を写す
4. registry が method の戻り値を読んだとき（`note_return_type_read`）、site があればその method が読んだ戻り値として残す。
   同じ file で先に推論済みの method は型が直接入り `body` に参照が残らないため、この記録で依存をつなぐ

最終 registry の解決後に、RBS の代わりに `trace::write_jsonl` が出力される宣言と記録を結合して出力する。依存先は `body` に残る
参照と、確定した registry で `body` を逐次解決し直したときに読んだ method の戻り値（`RETURN_TYPE_READS`）から
決める。解決 round 中の読み取りは共有 cache（`resolve_params_cache`）の hit で記録されないことがあり、
実行ごとに変わるため使わない。受け手の型が解決後に決まる method 参照も最終 registry で受け手を解決する。
method の由来は `MethodDef::origin`（`MethodOrigin`）が単一の正本で、RBS の出力可否や外部宣言の判定も
ここから導く。

## 有界性と拡張点

- 型の深さ、union の要素数、式木の fuel、collection shape の成長に上限を設ける。
- 上限に達した場合は panic / hang / OOM を避けて `untyped` へ縮退する。
- fuel は病的入力の安全弁で、通常のコードでは使い切らない。そのため同じ式を何度も推論しない。文の走査で
  推論した値は、`untyped` やまだ決まらない他の method の戻り値を含まなければそのまま文の値に使い、overload の
  選択も集めた引数型を使い回す。括弧や block の最後の文が入れ子になっても、式ごとの推論回数は深さで増えない。
  他の method の戻り値を待つ値は、文の走査で call site の記録が進むので推論し直す。走査中に stdlib / 外部 RBS
  の class を読み込んだ場合や、走査が local を変えた場合（collection への追加で要素型が広がるなど）も、走査の
  途中で推論した部分式がそれを見ていないので推論し直す。overload の選択も、引数を集めた後に class を読み込んだら
  集め直す。loop / block 内の local 代入も、次の pass の値を読むため推論し直す。
- block 付き呼び出しの文は、値を求める走査と外側の scope への効果を求める走査で block を 2 回走査し、入れ子の
  block ではこれが段ごとに重なる（`tests/pathological_inputs.rs` の `known_issue_nested_block_calls_grow_exponentially`）。
- 呼び出し元の引数が呼び出し元の parameter を 1 つだけ読む場合（`def update(a: self.a) = self.class.new(a: a)`）は、
  その parameter だけを解決し、他は `untyped` として返す。他の parameter も解決すると、それぞれが読む reader と
  call site を通ってこの method の parameter を再び求め、parameter 数に対して指数的に伸びる。default が
  他の parameter を読む場合は、全 parameter を解決する。
- ivar の値が union の要素より下でその ivar 自身を読む場合（`@h = h.dup`）、reader は値を展開せず参照のまま残す。
  展開すると書き込みのたびに値が入れ子になり、有限の型にならない。
- loop の fixpoint は、local の型が前の周回の型を入れ子に含んで育つ場合に入れ子の部分を `untyped` へ widening して収束させる。周回数の上限だけに頼らない。
- scope の local は永続 map（`inference/local_map.rs`）で分岐・周回・block の間で共有し、join は変わった local だけを見る。`return` / `next` / `break` の値は join ごとに一度だけ数える。
- 名前だけから戻り値を補う恒久テーブルは少数箇所に集約し、追加前に RBS / plugin で表現できないか確認する。
- framework DSL は中央の巨大な if-chain ではなく plugin registry に追加する。
- 個別リポジトリの動的 DSL 登録を解析コアへ持ち込まない。

性能の基準値は [performance.md](performance.md)、未完了の設計作業は
[roadmap.md](roadmap.md) に置く。
