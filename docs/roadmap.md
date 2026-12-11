# Roadmap

未完了の設計課題だけを置く。完了した項目、実装履歴、計測メモは削除する。
対応範囲は [capability-matrix.md](capability-matrix.md)、設計判断は [design.md](design.md)、
性能基準は [performance.md](performance.md) を参照する。

## 高

### メモリ

- [ ] snapshot container の殻を圧縮する
- [ ] LSP incremental state を Symbol / Fragment / SCC 単位へ整理する
- [ ] `ClassData` の共有と copy-on-write を広げる
- [ ] Batch merge の call site copy を共有化する

### 診断・速度

- [ ] block 内の型あり走査の呼び出しにも `missing_method` を出す。先に誤検出の原因（`reduce(nil)` の累積値が block の戻り値を含まない、`each { |a, b| }` で分解した要素が `nil` になる、関連や `find_by_sql` の要素型など）を直し、subject の差分が真陽性だけになることを確かめる

- [ ] coverage を file / source-site 単位で base/head 比較し、aggregate では隠れる局所的な `typed` → `untyped` / `unknown` 化をCIで検出する
- [ ] 受け手が分からない `each` / `each_with_index` などの block で、値が 1 つだけ渡されると決めつけない。今は `list.each { |*rest| rest[1].name }` や `list.each { |item, limit: nil| limit.name }` が `NilClass` の誤検出になる（`select` / `map` では `untyped`。`tests/cli.rs` の `known_issue_each_on_an_unknown_receiver_yields_exactly_one_value`）。

### AI agent 支援

agent が自ら使うのは、grep・ファイル全体の読み込み・テストによる誤り探しを、少ない token と手順で置き換える機能だけである。入口は少数に絞り、編集後の hook など context に直接返す経路を優先する。誤検出を出さない現在の診断方針は維持する。

- [ ] 常駐 server を用意し、CLI・MCP・hook が LSP と同じ `WorkspaceState` に接続する。毎回の全体解析をやめ、編集ごとの応答をミリ秒単位にする
- [ ] MCP を workspace 対応にする。現在は渡された source と同梱 stdlib RBS だけを解析するため、実プロジェクトでは agent が snippet を組み立てる必要がある
- [ ] MCP の位置指定に、行・UTF-16 列に加えてシンボル名（`User#full_name`）を受け付ける
- [ ] 推論シグネチャを RBS 形式で返すファイル / クラス outline を MCP と CLI に追加する
- [ ] レシーバ型で絞った references / callers を LSP と MCP に追加する。名前一致の候補とは「確実 / 可能性あり」で区別する
- [ ] 変更ファイルと影響範囲だけを検査し、前回から増えた診断だけを短いテキストと exit code で返す check を追加する。agent 向けの hook テンプレートも用意する
- [ ] `explain_type_at_position` で、`untyped` がどこから流れ込んだかを示す（`tyda trace` の縮退理由の記録を使う）
- [ ] シグネチャ変更で影響を受ける呼び出し箇所を返す
- [ ] クエリごとに時間の予算を設け、超過した部分は `untyped` と diagnostic を返す（固定の深さ制限は使わない）
- [ ] MCP 設定・hook・agent 向け指示をまとめて生成する導入コマンドを追加する
- [ ] subject 上の修正タスクで、tyda の有無による token 数・tool 呼び出し回数・成功率を比べる評価を用意し、tool の追加や説明文の改善はこの結果で判断する

### Tyda 開発の高速化

- [ ] `tyda trace` に、型が `untyped` に縮退した箇所と理由（深さ・union・budget の上限、循環）を記録する
- [ ] method 戻り値解決の slot wake で、`resolve_params_cache` の hit 時に読み取り（`RETURN_TYPE_READS`）が記録されず、読み取り集合が実行ごとに変わる。RBS 出力の差は subject で未観測だが、起こすべき再評価を逃しうるため、cache に読み取りを持たせて hit 時に再生する（attr reader cache と同じ方式）
- [ ] subject 差分の後退から最小シナリオを自動で切り出す
- [ ] `inference.rs`・`registry.rs`・`lsp.rs` を責務ごとに分割し、agent の読み込みとビルドの負荷を下げる

### gem の RBS 生成

gem の `lib/` を解析した出力を、そのまま RBS として読み込めるようにする。ダウンロード数上位 500 gem などの出力を公式 RBS の parser と `RBS::DefinitionBuilder` にかけて見つかった不備を known issue として記録している（`tests/scenarios/known-issues/rbs_output.md`、`library_inference.md`、`tests/pathological_inputs.rs` の `known_issue_*`）。

- [ ] 出力を公式 RBS で読み込めるようにする。ソースで宣言していない namespace（`class A::B` だけの `A`）の宣言漏れ、宣言の重複など
- [ ] CLI で、`sig/` などで宣言済みの定数を出力しない（メソッドは出力しない）。重複すると RBS::DuplicatedDeclarationError になる（`tests/cli.rs` の `known_issue_constant_declared_in_project_rbs_is_rendered_again`）
- [ ] 入力の大きさに対して時間が指数的に伸びるパターンをなくす（`known_issue_*_grow_*`）。固定の深さ制限ではなく、計算の共有や memo 化で直す

## 中

- [ ] block の値を返す ActiveRecord の API（`transaction`、`with_lock`、`connected_to_many`、`with_connection` など）も `connected_to` と同じく block の値を返すようにする。今は `untyped`
- [ ] Concern の includer 依存 DSL を拡張する（schema fallback、Devise、AMS など）
- [ ] 大規模 Rails での `--diagnostics` context scan を高速化する
- [ ] block callback の副作用解析を一般化し、外側で nil check 済みのivarがcallback内で誤って `nil` と診断されるケースを見直す（Redmine `Attachment#files_to_final_location` の `sha.update(@temp_file)`）。実際のmutationは引き続きnarrowingを無効化し、クラス・メソッド固有の例外は追加しない
- [ ] CLI のファイル単位推論で、後のファイルに依存する型を遅延参照として保ち、全体の集約後に解決する。別ファイルの model への `find(1)` が `untyped` になる、後のファイルで定義されるクラスの `when` が引数を `untyped` にする、concern の `included` で定義した scope を別ファイルの model から呼ぶと `ActiveRecord::Relation[self]` が残る、の3件（`known_issue_concern_scope_keeps_self_across_files`）（`tests/cli.rs` の `when_with_class_from_later_file_does_not_leak_other_arguments`）。シナリオ runner は他ファイルを先に解析するため、CLI でのみ再現する
- [ ] CLI のファイル単位推論で、別ファイルの model 本体と別ファイルのメソッドを正しく扱う。concern が reader を定義し直した列を、別ファイルから読むと schema の列の型（`String?`）のままになる（`tests/cli.rs` の `known_issue_read_in_another_file_ignores_reader_override_from_concern`。model 本体の `serialize` などの DSL は統合後の型を読む）。`Kernel#display` のように全 object が持つメソッドと同じ名前の列は、model 本体が `serialize` しても別ファイルからは schema の列の型を読む（`known_issue_read_in_another_file_of_a_column_named_like_a_kernel_method_takes_the_schema_type`）。基底 model が全 model に定義する query（`Org.first`）を別ファイルから読むと、基底 class（`ApplicationRecord?`）を返す（`known_issue_inherited_query_read_from_another_file_returns_the_base_class`。引数の位置で使う呼び出しは不明のままにする）。逆に model 自身のファイルでは、型の分かる `def` で置き換えた reader を読むと schema の列の型のままになる（`known_issue_own_file_read_ignores_typed_reader_override`。別ファイルからの読みは `def` の型を読む）。class method から別ファイルのメソッドを self 呼び出しすると、統合後の解決が class object 上の呼び出しだと知らないため、同名の instance method を読む（`known_issue_class_method_self_call_into_another_file_reaches_the_instance_method`。列の reader が同じファイルで見える場合は解決済み）。別ファイルに本体がある model の `Issue.open` は遅延参照になるが、それを入れた local から次の呼び出しをすると private な `Kernel#open` を読み、`IO?` 上の呼び出しになる（`known_issue_deferred_scope_named_like_kernel_open_resolves_to_io_for_the_next_call`）
- [ ] CLI のファイル単位推論で、別ファイルで定義したメソッドに渡した block の引数の残り。定義側の yield から束縛できるのは、yield する型が呼び出しの引数に依らない場合だけ。受け取った引数をそのまま yield するメソッド（`def with(value) = yield(value)`）を別ファイルから呼ぶと、参照が呼び出しの引数を持たないので block の引数が `untyped` になる。receiver のある呼び出しの戻り値は本体の再推論で型が付くが、継承したメソッドを receiver なしで呼ぶと戻り値が `untyped` になる（`tests/cli.rs` の `known_issue_block_of_a_method_from_another_file_misses_yielded_arguments`。同じファイルなら引数の型）。block 内の call site と ivar 代入を再推論の結果で書き換えるのは、メソッド本体の中の block だけで、class 本体やトップレベルの block、singleton の ivar と class 変数、`super` と多重代入の writer（`a.b, c = ...`）の call site は対象外。`--coverage` の参照箇所も、この再推論をした本体の中で block の値を待っていた箇所だけを判定し直す。block の値を call site や ivar に渡さない本体は再推論しないので、その中の block の値への引数付きの呼び出しは参照箇所として `untyped` のまま（別ファイルのメソッドの戻り値への引数付きの呼び出しと同じ）。`*rest` の block 引数は `Array[untyped]` のまま、receiver 自体が別ファイルの戻り値を待つ呼び出し（`other.items.each { |item| ... }`）の block 引数も `untyped` のまま。`Enumerable` のメソッドと同じ名前（`each_entry`）のメソッドを別ファイルで定義すると、block 付きの呼び出しが receiver を返す（`known_issue_block_call_named_like_enumerable_returns_the_receiver`）。LSP と scenario runner の複数ファイル経路は、他ファイルの snapshot にメソッド本体の要約（yield の型）を持たないので、別ファイルのメソッドに渡した block の引数は `untyped` になる
- [ ] CLI のファイル単位推論で、receiver が別ファイルの定義を待つ block 付き呼び出しが、文になっている呼び出しの receiver と引数の外（代入の右辺 `x = other.items.reject { |item| item.empty? }`、条件、`return` の値、配列リテラルの要素と、それらの中にある呼び出しの引数）にあるとき、その block を走査する。今は block 内の呼び出しが参照箇所にも diagnostics にも出ない（`tests/cli.rs` の `known_issue_coverage_skips_a_block_on_a_waiting_receiver_in_an_assignment`）
- [ ] CLI と scenario runner の結果をそろえる。単一ファイルでも `*args` の要素、class 内の再帰が CLI だけ `untyped` になり、別ファイルの値の定数（`LIMIT = 5`）をメソッドから参照するとディレクトリ指定の CLI で `untyped` になる（定数への代入 `MAX = LIMIT` は統合後に解決する）。引数で受け取った receiver への setter 呼び出し（`conn.session = self`）も CLI だけ ivar に届かず、reader が `nil` になる（`tests/cli.rs` の `known_issue_setter_call_on_a_parameter_does_not_reach_the_ivar`）。引数を返すメソッドに分からない値を渡す呼び出し元は、別ファイルなら CLI で `untyped` になるが、同じファイル内と表示経路では他の呼び出し元の引数の型を受け取る（`known-issues/param_inference.md`）。別ファイルの `initialize` で `[]` を入れた ivar への `<<` も CLI だけ記録されず、reader が `[ ]` のままになる（`known_issue_append_to_an_initialize_array_ivar_from_another_file_is_lost`。scenario runner は同じファイル内と同じ `[1]` を返す。class instance variable は統合後に反映済み）。block で `untyped` の要素を追加した配列を、block の後で要素のある配列と合流させたり `first` で読んだりすると、CLI だけ `untyped` が落ちて呼び出し側の型で推論し直さない（`tests/cli.rs` の `known_issue_array_a_block_filled_drops_elements_typed_by_callers`）。別ファイルの concern で定義した class macro が列の accessor を置き換えると、生成された accessor は統合後に `untyped` になるが、model 内でその列を読むメソッド（`def a = avatar`）は CLI だけファイル単位の列の型（`String?`）のまま残る（`tests/cli.rs` の `known_issue_method_reading_a_column_a_concern_macro_replaced_keeps_the_schema_type`。scenario runner は `untyped` を返す）。別ファイルで定義した method を instance variable の receiver から引数付きで呼ぶと、CLI だけ統合前に `Enumerable` の同名 method（`find_all` など）の overload を読む（`tests/cli.rs` の `known_issue_method_of_a_class_from_another_file_reads_an_enumerable_overload`。scenario runner は定義どおりの型を返す）。引数の一部が分からない値（`file.ready? ? file.parts : []`）を `initialize` に渡すと、引数は `untyped` になるが、その引数を入れた ivar の reader は CLI だけ分かる腕だけを残して `[ ]` になる（`tests/cli.rs` の `known_issue_ivar_from_a_partly_unknown_argument_drops_the_unknown_part`。scenario runner は `untyped` を返す。ivar の値の一部が分からないとき全体を分からない値として読むと直るが、同じ形の reader がすべて `untyped` になり、typeprof だけで参照 99 か所が typed でなくなる）。`#: Array[Integer]` や `T.let([], T::Array[Integer])` で宣言した ivar に `<<` すると、CLI だけ要素型が `untyped` になる（`tests/cli.rs` の `known_issue_push_to_an_annotated_array_ivar_drops_its_element_type`。scenario runner は `Array[Integer | String]` に広げ、どちらも宣言どおりの `Array[Integer]` が正しい。`known-issues/declared_type_widening.md`）。ジェネリックなクラスのメソッド（`#: -> E`、Sorbet の `returns(Elem)`）を、別ファイルから呼ぶ場合と呼び出し元から型が決まる引数を receiver にする場合（`def a(b) = b.get`）は、CLI だけ型引数で置き換えずに `E` / `Elem` を返す（`known_issue_generic_method_called_from_another_file_returns_the_type_parameter`、`known_issue_generic_method_on_a_parameter_returns_the_type_parameter`）。RBI の `sig` を source で定義したメソッド（`attr_reader`、`class << self` の singleton method）は、呼び出し元では RBI の型を読むが、CLI だけメソッド自身の出力が source の推論のまま（`-> 0`、`-> A`）になる（`known_issue_rbi_sig_does_not_type_a_source_method`）。`helper_method :name` の後に書いた `def name` の戻り値は、CLI だけ `helper_method` が宣言した `untyped` のまま残る（`tests/cli.rs` の `known_issue_method_defined_after_helper_method_loses_its_return`）。Rails が `Gemfile.lock` にだけ現れる project（gemspec 経由で Rails に依存する gem）では、別ファイルの method の戻り値を receiver にした ActiveSupport の String inflection（`name.underscore`）が CLI だけ `untyped` になる。plugin は有効になるが、統合後の registry が Rails mode を引き継がない（`tests/cli.rs` の `known_issue_string_inflection_without_a_rails_gemfile_is_untyped`）。scenario は CLI 経路を確かめないため、両経路を比べる仕組みも用意する
- [ ] Ruby の意味論どおり、未初期化の ivar の値に `nil` を含める。`initialize` のすべての経路（class instance variable は class body）で代入される ivar だけを非 nil とし、それ以外の reader と参照は `T?` にする。この `nil` による `missing_method` は除外せずに報告する。意図して使う箇所は `# tyda: ignore[missing_method]` で抑制する。既存 scenario の期待値も合わせて直す（`known-issues/ruby_methods.md`、`ruby/variable/instance.md` の known issue）
- [ ] TODO: 未初期化の ivar に由来する `nil` 診断の重さを検討する（他の `nil` と severity を分けて warning にするか、など）
- [ ] 保存前の ActiveRecord model を推論で区別する。既定は tapioca・rbs_rails と同じく保存済みで valid な model の契約とし、`null: false` のカラムと必須の `belongs_to` は非 nil にする。そのうえで `find` / `where` / association から来た値は非 nil のまま、`new` / `build` から来てまだ保存していない値だけカラムと association を `nil` を含む型にする。値の出どころを追えない RBI 生成ツールは全体を nilable にする設定（tapioca の `ActiveRecordColumnTypes`）しか持てないが、Tyda は推論で実際に危ない箇所だけを捉える。全体を切り替える設定は、要望が出るまで追加しない
- [ ] CLI で、別ファイルの module に定義した呼び先が書く ivar も要約し、self facts を保つ。今は別ファイルの呼び先を何でも書くとみなすため、`@account = Acc.new` の後に別ファイルの `Helper#label_of` を呼ぶと `@account` が `Acc?` に戻る（`tests/cli.rs` の `known_issue_self_call_into_a_module_from_another_file_drops_ivar_facts`、mastodon `ActivityPub::ProcessAccountService#create_account`）
- [ ] CLI で、別ファイルの `module_function` への呼び出し（参照として残る）に続く引数付き呼び出しの引数を保つ。`App::Version.to_s.split("+")` が `Array[String]` ではなく `untyped` になる（`tests/cli.rs` の `known_issue_call_with_arguments_on_a_deferred_module_function_is_untyped`、mastodon `SoftwareUpdateCheckService#version`）
- [ ] `describe` という名前の self メソッドの呼び出しでも self facts を保つ。今は他の名前なら保つ絞り込みが消える（`tests/flow_diagnostics.rs` の `known_issue_self_call_named_describe_drops_ivar_facts`）
- [ ] predicate メソッドが確かめた ivar の状態を、その真側で呼ぶメソッドにも渡す。`queue_deletion! if not_yet_deleted?` の `queue_deletion!` 内の `@account` が `nil` を含まない（`tests/flow_diagnostics.rs` の `known_issue_predicate_self_call_does_not_narrow_the_ivar_it_checks`、mastodon `ResolveAccountService#queue_deletion!`）
- [ ] 述語メソッドの結果で別メソッドの戻り値を絞り込む（TypeScript の `x is T` のような型ガード）。Devise の `current_user` は `User?` なので、`user_signed_in? && current_user.x` や `authenticate_user!` の後の呼び出しでも `NilClass` の `missing_method` を報告する。RBS に型ガードの表現が入ったら対応する（mastodon `ApplicationController`、rubygems.org `SessionsController`）
- [ ] 相関する条件を関連づけて local を絞り込む。`raise if replay.nil? && target.nil?` の後に `replay` / `target` のどちらかで代入した local が `nil` を含まない（`tests/flow_diagnostics.rs` の `known_issue_correlated_conditions_do_not_narrow_a_local`、mastodon `Mastodon::CLI::Accounts#migrate`）
- [ ] module の `self.class` に続く呼び出しの引数を、include する class の method に渡す。今は引数が call site として残らないため、引数で戻り値が決まる method（`def self.order(key) = [key]` を `self.class.order(:lft)` で呼ぶ）の該当部分が `untyped` になる（`known-issues/library_inference.md`）
- [ ] 慣習で `void` にするメソッド（`set_*` など）の戻り値を、別ファイルの呼び出しが値として使っていれば `void` にしない。今は同じファイルの receiver なしの呼び出しだけを見るため、concern の `set_stamp` を includer が `{ stamp: set_stamp }` と使っても `void` になる（`known-issues/rails_dsl.md`）
- [ ] RBS を更新して `Pathname#expand_path` が `Pathname` の引数を受け付けるようにする。同梱の RBS 4.1.3 は `(?String dir)` で、RBS master は `?path? dir`（`tests/flow_diagnostics.rs` の `known_issue_pathname_expand_path_rejects_a_pathname_directory`、rubygems `Bundler::Settings#base_path_relative_to_pwd`）
- [ ] attr_writer に渡した値を ivar の型に含める。`self.conn = nil` の後の `@conn.close` が `NilClass#close` にならない（`tests/flow_diagnostics.rs` の `known_issue_attr_writer_nil_does_not_reach_ivar`）
- [ ] PR 154 の subject 差分で見つけたが、最小再現ができていない後退を調べる。Redmine `link_to_project` の引数が `(Project | untyped)?` から `untyped?` になる。`respond_to?` を確かめる述語メソッドなど、別メソッドのガードを越えた nil・missing method の誤検出（条件なしの `before_action` が self メソッドの nil で止める場合は action 内で非 nil にする）
- [ ] 明示した型（`#:`、`# @rbs @ivar`、attr の `#:`、`T.let`）を権威として扱う。今は後の `<<`・`[]=`・再代入で宣言した型が広がる。広げずに、宣言と合わない書き込みを `argument_type_mismatch` などで報告する（`known-issues/declared_type_widening.md`、`tests/flow_diagnostics.rs` の `known_issue_push_to_a_declared_array_is_not_checked` など）
- [ ] 公式 RBS inline・rbs-inline・Sorbet の注釈の対応漏れを埋める。シグネチャ付きメソッドの本体を推論に使う、`# @rbs @ivar`・`include M #[T]`・`module-self`・`@rbs skip`・`Data.define` のメンバー型などを読む、型変数を呼び出し側に漏らさない、`T::Array` などを RBS に変換する（`known-issues/rbs_inline_*.md`、`known-issues/sorbet_*.md`）。`#:` の型注釈が式全体でなく内側の式に当たる診断の誤検知も直す（`known_issue_inline_type_assertion_applies_to_the_innermost_expression`）
- [ ] 別のメソッドから追加する配列の ivar を tuple にしない。長さと順番が分かる（同じメソッドの中で直後に追加する）なら tuple、分からないならリテラルの union の配列（`Array[0 | 1]`）、それも追えないなら通常の配列（`Array[Integer]`）にする。`merge!` で別のメソッドから変える Hash の ivar も、読む側で変更前の値を含める（`{ verbose: bool }`）（`known-issues/collection_mutation.md`、`ruby/class/ivar_collection_ops.md` の known issue）
- [ ] 必須キーワード引数と、`define_method` / `define_singleton_method` に渡す block・lambda の必須引数も、必須位置引数と同じく、読み出しがすべて戻り値に流れるなら型パラメータにする（`[X] (x: X) -> X`、`ruby/method/keyword_args.md`・`ruby/method/define_method.md` などの known issue）
- [ ] `&block` を渡し先へ渡すだけのメソッドで、渡し先が block なしの呼び出しで `Enumerator` を返すなら、戻り値に `Enumerator` を含める（`known-issues/block_flow.md` などの known issue）
- [ ] 同じファイルで load 時に定義より前に読む定数（`A = B + 1` の後に `B = 1`）を診断する。型は後の定義から推論したまま、壊れた部分だけを報告する。別ファイルは読み込み順が分からないので Unknown として沈黙する
- [ ] Ruby 3.3 以前では、既定値の中の引数なし `super` が、まだ代入していない引数を渡さない（3.4 以降は `nil` を渡す）。Ruby version に合わせる（`ruby/method/super_calls.md` の known issue）
- [ ] literal を receiver にした呼び出しを畳み込む規則（`"a,b".split(",")` → `["a", "b"]`、`"name".to_sym` → `:name`）を、`literals.rs` の固定リストではなく、Tyda が同梱する RBS の `%a{...}` 注釈で宣言する。`42.to_s` は `String` なのに `[1].map(&:to_s)` は `Array["1"]` になるなど、今は呼び方で結果が変わる。`send` / `define_method` / `const_get` の名前解決もこの値に頼るため、畳み込みをやめて `untyped` を増やすことはしない
- [ ] Ruby / Rails version、framework DSL、scenario coverage を継続する

### ジェネリクス

推論したジェネリクスを RBS に出す。本体だけから決まる型のほうがコードとして正しいため、呼び出し元の型の union より型変数を優先する。出力を切り替えるオプションは作らない（推論が複雑になりバグの元になるため）。RBS 3.6 以降の構文（union の bound など）を前提にし、古い RBS や Steep の対応は各ツール側の課題とする。RBS 入力の読み込みを固めてから出力に進む。

- [ ] インライン RBS / Sorbet `sig` の型名を、書いたクラスの中から内側の名前空間順に解決する（RBS と同じ規則）。今は `class Outer` の中の `#: -> Inner` が推論で `Outer::Inner` にならない（`known-issues/ruby_methods.md`）。`.rbs` の `class Outer` の中の `-> Inner` も同じで、RBS 入力全体の名前解決として直す。出力は書いたとおりの名前を保つ
- [ ] Proc / lambda リテラルの引数の型を推論して `^(A) -> R` で出す。`Type::Proc` は引数の型を持ち、RBS の必須位置引数だけの proc（`^(Integer) -> String`）はその型で出す。リテラルの引数は呼び出しごとに束縛するため `untyped` のまま、任意の数の引数を受け取る proc は `(^(?) -> R)` のまま
- [ ] interface の bound は使わない。任意のメソッドの組み合わせを表せないため、union の bound を基本にする
- [ ] ユーザー定義クラスのジェネリクス（`class Box[T]`）の推論は最後に検討する。ivar の数だけ型変数が増えないよう、ivar への書き込みがすべてコンストラクタ引数の受け渡しだけの場合などに限る
- [ ] 呼び出し元が1種類だけのときに具体的な型で出すかは、使い勝手を見て決める

## 低

- [ ] `.rbi` 宣言の visibility を取り込む
- [ ] deferred param receiver の連鎖・arity 依存ケースを広げる
- [ ] `argument_type_mismatch` の arity / external param 対応を広げる
- [ ] LSP references / completion を拡張する
- [ ] stdlib nested declaration の汎用 index を追加する

## 健全性

- [ ] demand-driven receiver post-pass を再評価する
- [ ] method-return-ref の依存グラフを SCC 単位で解き、収束しない循環を `untyped` にする方式を再考する
- [ ] method-return-ref の解決（`resolve_global_refs`）から深さ 12 の上限を外す。上限を外すと循環の中の結果を memo できず、gitlab の round が 0.3 秒から 5 秒になる。循環に依存する結果を、依存先が解決中の間だけ再利用する memo が要る（`TYDA_GUARD_STATS` の `GlobalRefDepth`）
- [ ] `--diagnostics` が、同じクラスの receiver を通る再帰を block の中に複数持つ method で終わらない（main でも同じ。`case tree when Hash then tree.map { serializer.walk(...) } when Array then tree.flat_map { serializer.walk(...) } else serializer.represent(tree) end` の形で、25 行の入力が 25 秒を超える）。遅延参照の解決が caller 文脈へ入るたびに memo と解決中集合を空から作り直すため、文脈をまたぐ循環を検出できない。解決中集合を入れ子の解決で共有する
- [ ] ivar や attribute reader の条件による絞り込みで、別メソッドの引数への参照を含む型やまだ `untyped` の型を遅延参照として後ろへ送る。先に call site ごとの引数の境界を残す必要がある（今は呼び出し元メソッド単位でまとめるため、後で `untyped` に解決された引数が他の呼び出しの証拠を消す）。今は別メソッドの引数への参照を読む側で束縛してしまう（`known-issues/param_inference.md`）
- [ ] 一つの引数の型が `untyped | T`（`find_options&.dup || {}` を返すメソッドの呼び出しなど）のとき、引数の型を `untyped` にする。今は `untyped` の部分が落ちて `T` だけが引数の証拠になる（`known-issues/param_inference.md`）
- [ ] `&block` で受けた block を渡した先が後で決まる場合も、渡した先の block の型を使う。今は、receiver が instance variable や引数（`@items.each(&block)`）、渡した先の class が同じファイルの後ろで定義される場合（`Later.new.run(&block)`）、無名の block 引数（`def open(path, &) = File.open(path, &)`）で block の引数が `untyped` のまま残る（`known-issues/block_flow.md`）
- [ ] 既定値のある位置引数に分からない値を渡す呼び出しがあるとき、引数の型を `untyped` にする。必須の引数は `untyped` になるが、既定値のある引数は出力時に分からない部分が落ちて分かる部分だけが残る（`(?bool flag)`。`tests/cli.rs` の `known_issue_optional_parameter_drops_an_unknown_argument`）。`--coverage` は同じ引数を untyped と数えるので、出力と数え方も食い違う
- [ ] receiver を通る再帰のうち、引数付きの呼び出しを挟むもの（`@parent.level + 1`、`@parent.path + [@name]`）を解く。遅延参照は引数を持たないため、戻り値の位置の循環しか落とせない。反復で最小不動点を求める
- [ ] batch resolution を読み込み順に依存しない形にする。解決は `raw_return_type` を上書きするので、後から読み込んだ stdlib 宣言では取り戻せない結果がある（宣言を解決前に一括で読み込むと、改善と悪化の両方が出る）。元の型と解決済みの型を分けて持ち、宣言が増えたら元の型から解き直す
- [ ] 解決後に stdlib 宣言が増えたときの全クラス再解決をなくす（gitlab/app で約 0.13 秒、`TYDA_RESOLUTION_TIMING` の `stdlib-declarations`）。新しい宣言に依存する slot だけを解き直す
- [ ] instance 変数に入れた別ファイルの戻り値への引数付き呼び出し（`@count = Counter.count; @count + 4`）を再推論する（`tests/cli.rs` の known issue）
- [ ] `DirtyPattern`、`CallSiteStore`、LSP scan state を段階的に整理する

個別 repository の runtime DSL 登録（Redmine など）は対象外。型が必要な場合は外部 RBS / RBI
を入力する。
