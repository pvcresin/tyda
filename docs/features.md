# Features

Tyda は Ruby / Rails のコードから型を推論し、RBS を出力する CLI、LSP、AI agent 向け MCP server を提供する。
対応状況の正本は [capability-matrix.md](capability-matrix.md)、設計上の線引きは
[design.md](design.md) に置く。

## プロダクト

- Ruby source と `.rbs` を中心にした query 型推論 engine
- CLI の RBS 出力、JSON Lines diagnostics、型カバレッジ JSON
  - RBS 出力は公式 parser が受理する構文に限る。戻り値の union / intersection は括弧で囲み、
    型注釈のない `&block` は `?{ (?) -> untyped }`、Float literal は `Float` で出す。RBS がそのまま読めない
    Symbol literal は `:"a-b"` と引用し、String / Symbol literal の制御文字は `\e` や `\x00` とエスケープする。識別子でも
    演算子でもないメソッド名（`define_method("a-b")`）は `` `a-b` `` と囲み、RBS が書けない位置引数の名前（`x?`）は省く。戻り値の `void` を含む
    union は使える値がないため `void` にまとめ、引数・要素・bound など値の位置の `void` は `untyped` にする
  - ソースの `class` / `module` と `Class.new` / `Struct.new` の定数で宣言した class は、メンバーがなくても
    宣言する（`class A::B` の外側の `module A` を RBS が要求するため）
  - メソッドと定数の型に残った短いクラス名は、どのクラスも宣言していなければ、Ruby の定数探索（外側の名前空間、次に
    superclass と mixin）で見つかる完全名で出す（後のファイルにある superclass の `Version` → `Ca::Abstract::Version`）。
    compact な宣言では RBS が外側の名前空間を探さないため。クラス alias 定数は対象の名前、値の定数の
    `singleton(X)` は値の型にする
  - 再オープンした generic な core class（`class Hash`）は core の型パラメータ付きで宣言する
    （`class Hash[unchecked out K, unchecked out V]`）。core のメソッドは読み込まず、ソースの定義を優先する
  - superclass と mixin は、ソースで相対名（`class ServerError < Error`）でも完全名（`Fx::Error`）で出す。
    compact な宣言（`class Fx::ServerError`）では RBS が `Fx` から名前を探さないため
  - 型引数を書かずに参照した generic class（`class Pairs < Hash`、`include Enumerable`、要素型が分からない
    `Array` / `Hash`、`is_a?(Set)` / `when Range` で絞った値、`rescue NoMethodError => e`）は、型パラメータの数だけ
    `untyped` を補って出す（`Hash[untyped, untyped]`、`Set[untyped]`）。型引数は出力でだけ補い、推論では
    `each` などから要素型を決める。CLI はライブラリのクラスの型パラメータ数を、読み込んだ RBS から引く
  - class / module を定数参照で代入した定数（`A = B`、alias の連鎖）は、定数宣言ではなく対象の種類に
    合わせた `class A = B` / `module A = B` で出す。
    `Class.new` の結果のように型だけが `singleton(...)` の値定数は従来どおり定数宣言にする
  - 値を入れた定数の下に書いた定数パス（`Holder = lookup(...)` の後の `Holder::Item = 1`）は、名前空間がないため宣言しない
  - `.rbs`（`sig/` や gem_rbs_collection など）で宣言した定数と `class A = B` / `module A = B` は
    参照の解決にだけ使い、出力しない。Ruby で定義した定数に `.rbs` の宣言があれば、宣言の型で出す
- TypeProf VSCode 拡張と接続できる LSP server
- stdio MCP server による AI agent 向けの位置指定型推論と、明示queryによる同一source内の型由来説明
- Rails / gem DSL plugin
- Sorbet `sig` / `.rbi` の実験的な補助
- wasm playground（[Playground](https://pvcresin.github.io/tyda/playground/)）

## Ruby 推論

主な対応範囲は次のとおり。

- class / module / method / mixin / constant / local / instance variable（LSP / Playground の定義・参照 hover を含む。宣言済み引数の定義位置も対象）
- method dispatch、visibility、`super`、singleton method、refinement（`include` / `prepend` /
  `extend` の適用順を反映。`class << self` 内の `include` は `extend` として出力。有効な refinement は Array / Hash の literal shape や subclass にも祖先順で適用する。静的に完全な `Module#ancestors` は順序付き `Tuple`。トップレベルの
  local receiver も呼び出し時点の型で解決し、型は解決済み receiver の宣言（RBS / source）か plugin からだけ決まり、untyped receiver の呼び出しは `to_s` や `==` を含め常に untyped（`untyped | nil` で `NilClass` にないメソッドも同じ）。メソッド名から戻り値を推測しない。`super(...)` の引数転送と method call の keyword splat から optional keyword 型を広げ（key ごとの値が分かるのは record だけなので、`{ **args, k: v }` や `args.merge(k: v)` で `args` の key が不明なら明示された key だけを根拠にし、`Hash[K, V]` の値をすべての keyword に配らない）、明示的な `super` に渡す `&block` には親 method の既知の block contract を反映する。名前付き `**rest` は個別の keyword 引数を除いた caller record から推論し、動的な keyword hash でも標準 Hash API の key 型（`keys` は `Symbol`）を保つ。`obj[key] = value` は RHS を返し、`obj.[]=(...)` はメソッドの戻り値を保つ。`alias_method` は alias 元の keyword signature と戻り値参照を保持し、source method return refを含む union receiver の引数なし call も後段でarmごとに解決する）
  `untyped` の腕を持つ union receiver への呼び出しは内部で腕ごとに解決し（`untyped | Pathname` の `join` は内部で `untyped | Pathname`）、`nil` の腕は dispatch しない。RBS・hover・code lens では、`untyped` の腕を含む union は RBS の意味どおり `untyped` と表示する。
- block / Proc / lambda / `yield` / Enumerable / Enumerator / Lazy（同じdispatchのsource overrideがない `block_given?` / 安定した `&block` のガードとcall block内のyieldからrequirednessを推論し、明示RBSのblock契約を優先。`Enumerator::Lazy.new` は既知 enumerable source の要素型を block に渡し、yielder への送信型から出力要素型を推論。遅延解決された source method return を
  block dispatch 前に反映し、source method の yield 型に呼び出し引数を代入し、block signature にも positional / keyword method parameter の型を反映し、`&` で渡された Proc / lambda の戻り型にも yield 引数型を反映し、tuple の要素 union とリテラル演算を block 内へ伝播。既知の空配列に対する
  `map` / `collect` / `map!` は空の結果を保ち、source-defined `map` / `collect` override の戻り型を優先し、遅延 block return でも標準 `map` / `collect` の Array shape を維持し、
  単一要素配列リテラルを identity block で `map` / `collect` した場合も要素 shape を維持。source method の yield summary は early-exit guard と分岐内の local 代入を反映し、receiver 付き呼び出しの block 内の yield には block 引数の型を渡し（parameter レシーバはメソッド本体の replay で決める）、`&block` を receiver 付きの呼び出しへそのまま渡すメソッド（`File.open(path, &block)`）は渡した先が block に与える型を自分の block の引数にし、
  loop 内 yield は条件による local の絞り込みを反映し、statement 位置の pre-test `while` で条件全体が括弧付き単一 local 代入の場合に限り body を絞り込む。複合条件内の代入、式位置の loop、post-test loop は対象外。`for` は source-defined `each` の yield 型を
  index に反映し、単一 yield の複数 block 引数への destructuring も tuple / Array の形に沿って扱う。
  全経路で yield が保証される場合だけ本体が必ず実行されると扱い（source method が位置引数で分岐する場合は、その引数に渡されたリテラルの真偽と `when` の一致で経路を選ぶ）、そのblock末尾のnon-local `return` 後は呼び出し後の処理を到達不能とする。Array / Tuple の `sort_by(&:method)` は要素型を保つ。`map(&:method)` などの symbol proc は block の `e.method` と同じく、Ruby で書かれたクラスなら別ファイルで定義された method の戻り値も統合後に解決する（RBS が宣言するクラスにない method は `untyped` のまま）。yield 型が不明な
  保存された Proc / lambda の callsite では、確定した receiver 型の標準 RBS method を読み込み、引数推論に反映する。Proc / lambda リテラルの `call` / `.()` / `[]` は source method と同じ引数束縛（optional の既定値、rest、post、keyword と既定値、`**rest`、block 引数、keyword を受けない parameter への Hash 化）で戻り値を求め、proc は Ruby と同じ条件で単一の配列引数を展開し、lambda 内の `return` / `break` は lambda の値にする。定義したメソッド内での lambda の呼び出しは、本体で代入する外側 local をその文の後に join する。yield 型が不明な
  block 引数は `untyped` にする。定義が後から見える（同じファイルの後ろ、CLI では別ファイルの）メソッドに渡した block の引数は、その定義の yield の型で解決し、block 内の代入や呼び出しの引数にも反映する。CLI では、block の値から計算した値（`line.split(",")`）を渡した先の引数や ivar も、統合後に本体を推論し直して同じファイルの場合と同じ型にする）
- Array / Hash / Set / Tuple / Record の要素型と shape。unknown な値を `Kernel.Array` に渡した結果は `Array[untyped]` を保ち、unknown な添字の Array index は `untyped` を保つ。型引数のない `Hash` の iteration も key/value を別々の `untyped` block 引数として扱い、keyword-rest の caller record が持つ optional key を保持して `Hash#[]` の `nil` と `Hash#fetch` の fallback / block を反映する。`Hash#delete` は既知のvalue型に `nil` を加え、value型がunknownなら `nil` だけに誤縮退しない。Record の `Hash#fetch` / `Hash#fetch_values` は欠落キーと fallback を反映し、`Array#clear` の呼び出し結果は空 Tuple にし、instance variable の共有要素型は維持local と同じメソッドで書いた instance variable の Hash に `h[k] = v` / `h[k] ||= v` で書いたキーは、その後の `h[k]` から暗黙の `nil` を除く（self のメソッド呼び出しや再代入で無効にする）。
- `h[key] = v` / `h[key] ||= v` で書いた key は、同じ key を読むまで存在する（`Hash#[]` が `nil` を含まない）。key は静的な値、local、local からの引数なし呼び出しの連鎖（`item.key`）で、local を再代入するまで同じ key とみなす
- ループ後の到達性はリテラル条件だけで判定する（推論型では後続コードを捨てない）。抜けられない `while` / `until` / `for` の後は戻り値に含めず、ループの値は `break` 値と正常終了の値の union にする。`next` の直前の local は `while` / `until` / `for` / block の次の周回と終了後へ、`break` の直前の local はループや block 呼び出しの後へ join する。`while` / `until` の条件による body 内 local の絞り込みは、最初だけでなく各周回の先頭に適用する。周回後の local の型が周回前の型をそのまま入れ子に含む場合（`r = [r, *items]`）は、再帰型を RBS で書けないため入れ子の部分を `untyped` にして fixpoint に収束させる。rescue の先頭が本体の唯一の `raise ... if P` と同じ `retry if P` なら、その rescue は値を返さない
- if / case / rescue / safe navigation / pattern matching の flow narrowing。`x&.m` の結果に対する `nil?` と、`nil` 以外の literal との `==` / `!=` では、結果が非 nil になる分岐で receiver `x` を非 nil に絞る。同じファイルで無条件に1回だけ定義した source instance method が、先頭付近の `return false unless param`（`return` / `return nil` も可）で必須引数を確かめ、その引数を再代入しない場合、self 呼び出しの真側でその位置に渡した local を truthy に絞る。subclass・prepend・refinement・alias による置き換えがある場合は絞らない。`is_a?` / `kind_of?` / `instance_of?` と標準 `Class#===` はclass constantをlexical scopeで解決して条件の型を絞り、既知の親型は判定対象の既知の子型まで絞る。`is_a?` / `kind_of?` と標準 `Class#===` では、クラスが分かっているgeneric型の型引数が `untyped` でも外側の継承関係で判定する。双方の継承関係が明確に不一致な分岐は到達不能として扱う。継承関係が不明な既知型は安全側に保ち、標準のclass predicateでunknown inputを検査した真側は対象クラスまで絞る。有効なrefinementがpredicateを変える場合は分岐を絞らない。静的に到達不能な `if` 分岐は推論せず、別メソッドから集約した型だけではinstance variableの分岐を到達不能と判定しない。結果が静的に決まる no-arg `empty?` による分岐も絞り、終了分岐の local を後続へ混ぜず、片側だけで代入された local は未代入経路の `nil` を含める。標準の `Class#===` による postfix の local 代入条件や、pure な no-arg ivar reader の再呼び出しも扱い、安定した primitive 型で分岐先を区別できる場合は、片側だけで初期化された local を含む相関も反映。標準RBSの `nil` / `true` / `false` literal pattern と class pattern は一致する型と残りの型を分け、source-defined case equality ではクラス型による絞り込みをしない。ただし `Const === x` の呼び先が同じファイルの source `===` で、本体が唯一の必須引数を絞る単一の式なら、その条件の絞り込みを呼び出し側の引数へ移す（`case` / `in` と複数ファイルにまたがる定義は対象外）。閉じた型の rightward assignment は成功後の subject local を一致型へ絞る。括弧で囲んだ pattern predicate の capture は真側と直接代入後の local に反映し、不一致時は `nil` または既存値を保つ。裸の `rescue => e` は静的に分かる `raise` / `fail` の StandardError subclass を反映し、不明な raise は `StandardError` にする。ASCII の単純な literal regex と literal string の `=~` は分岐を絞り、option / metacharacter / 複数capture / 動的な文字列は unknown にする。regex literal との `=~` / `match` や、regex literal を渡した `sub!` / `gsub!` が真になる分岐（if の条件や `return unless` の後）では `$1` などを `String?` にし、`?` / `*` / `{0,}` / `|` / lookaround の下にない必須の capture group は `String` にする。optional parameter の default だけが確定している場合は参照を早期解決せず、snapshot replay で parameter / method return / variable reference を解決してから truthy / falsy projection を適用する。truthy 条件が `bot` になる receiver は missing-method 診断の対象にしない数値 literal の pattern と `==` は Integer と Float をまたいで数値として比較し、`==` の真側は subject の数値 class を保つ。
- `if` の単一 `&&` 条件で、左辺が local read、右辺が直接の local assignment の場合は、短絡時の未代入経路と右辺代入値のtruthy / falsy projectionを分岐 local に反映する。guardと代入先が同じlocalの場合も分岐ごとの値を保つ。右辺内で別localを変更する副作用はbranch scopeへ反映しない。入れ子の複合条件や別の左辺 / 右辺構文は対象外
- optional parameter の `nil?` / `== nil` guard 後は、遅延参照から `nil` だけを除き、`false` は残す
- 標準の no-block `Array#any?` と `Array#all?(Class)` を同じ `&&` 条件で確認した直後は、同じ local Array / `Hash#values` の `first` を非空かつ class 型で絞る。block・source override・refinement を含む場合や、間に別の文がある場合は絞らない
- `Array[T]` の local に対する標準の `size` / `length` の比較・`!empty?` guard と truthy な `values[i]` 条件は、要素 fact として残す。範囲内の literal index の `[]` は `T`（truthy 条件の添字は `nil` / `false` を除く）、範囲内から始まる `[start..]` / `[start, length]` は `Array[T]` にする。local の別用途・再代入・任意の call / `yield` / `super` を含む文や source override・singleton method がある場合は fact を捨てる
- 多重代入（右辺の要素数が分からない splat は Array として分解する）、右辺型を使った RBS operator overload の選択と source-defined operator を優先する operator-write、method 内の instance variable 再代入（literal を receiver にする引数・block なしの call の結果も含む。式が読む fact は末尾の call より先に評価される）、文字列・シンボル補間（静的な literal / union の展開を含む）
- RBS overload は呼び出しの引数の型で選ぶ。union の引数を丸ごと受け取る overload がなければメンバーごとに選び、戻り値を union にする（`Date.today - (flag ? 1 : Date.today)` は `Date | Rational`）。どの overload も受け取らないメンバーは実行時に例外になるので戻り値に加えない。`T | nil` の receiver は `T` と同じ overload を選び、引数が分からず overload ごとに戻り値が違う場合は `T` と同じく `untyped` にする。型が分かっている instance variable の receiver も引数で選ぶ（`@to - @from` は `Rational`、`@level * 256` は `Integer`）。引数を保持しない遅延参照は、すべての overload が引数を必要とし戻り値が異なる method（`Date#-` など）を先頭の overload で推測せず `untyped` にする
- Thread / Fiber / Queue の bounded な値伝播。Queue は未解決の要素型を既知の sentinel 要素で上書きしない
- module の instance method の `self.class` は、その method を実行する object の class として読む。include する class（その subclass を含む）から呼ぶと `singleton(その class)`、module 自身の宣言は mixin するすべての class の union、`extend` で取り込んだ object では `singleton(Class)` / `singleton(Module)`、どこからも mixin されていなければ RBS の `Kernel#class` どおり `Class`。どの class でも同じ答えになる呼び出しは引数も使ってその場で推論する: concern の `class_methods` のように module が include 先の class に持ち込む class method と、`self.class.name` のように `Class` 自体が宣言する method（private と、戻り値が `untyped` や `self` のものを除く）。`self.class.table` のようなそれ以外の呼び出しと、receiver なしで呼ぶ module の method の戻り値は、呼び出した class ごとに解決する。引数の既定値に書いた `self.class`（`def rows(scope: self.class)`）も同じように読み、別の method に引数として渡した `self.class` は、渡された側の parameter で mixin する class の union になる
- 呼び出し側の引数から parameter 型を集める。`untyped` だけの引数と `untyped` の腕を持つ引数は型を加えず、`untyped` と `nil` の union は `untyped` のまま保ち、到達不能な分岐の `bot` 引数は加えない。要素数が分からない splat 引数は arity が合うすべての要素数で束縛し、optional parameter にも要素型を加える。Ruby が暗黙に呼ぶ writer（多重代入の `a.b, c[i] = ...` の `b=` / `[]=`、`a.b += 1` や `a.b &&= v` の `b=`）も通常の呼び出しとして記録する。親クラスの本体にある `self` 呼び出しの引数は、その method を上書きするすべてのサブクラスの定義へ渡す（superclass chain が対象で、mixin の上書きは対象外）。呼び先が親自身にないか、本体が返らない（`raise NotImplementedError` の）場合は、親の呼び出しがサブクラスの戻り値を読む。module のメソッドが、本体が `raise NotImplementedError` だけの同じ module のメソッドへの self 呼び出しで終わり、そのために戻り値が `bot` になる場合は、module を include するクラス（とそのサブクラス）の定義の戻り値の union を宣言の戻り値にする（上書きの型が不明なら `untyped`。union の一部の `bot` には何も足さない）。LSP の表示は、現在のファイルの抽象メソッドを上書きする別ファイルのクラスを workspace から読み込んで同じ規則で解決する
- splat は Ruby の `to_a` 変換に従う。`[*x]`、`Kernel#Array(x)`、`push(*x)`、呼び出しの `*x` で同じ規則を使い、Array / Tuple はその要素、`nil` は要素なし、`to_a` を持つ値はその戻り値、`to_a` を持たない値は自身を要素にする（literal 以外の名前型はサブクラスが `to_a` を足し得るので要素数を確定しない）。parameter など後で分かる値は要素型だけを遅延参照として残し（値は `Array` のまま扱う）、型が分かってから展開する。`a[start, length] = v` と `a[range] = v` は Array の `v` を要素として加える。複数の block parameter は yield された単一の Array を分解し、`*rest` だけの block parameter は分解せずにそのまま受け取る（`[[1, "a"]].map { |*xs| xs }` は `Array[[[1, "a"]]]`）。`each_with_index` / `each_with_object` / `with_index` / `with_object` の Enumerator は 1 回に 2 つの値を yield する。`map` / `flat_map` / `filter_map` / `each` / `take_while` / `count` / `find_index` / `any?` 系 / `to_h` / `uniq` の block はそれを別々の引数として受け取り（`each_with_index.map { |s| s }` の `s` は要素）、ほかの Enumerable メソッドは 1 つの Array にまとめて渡す（`select` / `find` / `sort_by` など）。この Enumerator は直接の呼び出し、`lazy` を挟んだ呼び出し、同じスコープでそれだけを代入したローカル変数から判別する。`Enumerator#each` に block を渡すと、RBS どおり元の反復の戻り値（`R`）を返す。異なるクラスの union を receiver にした block 呼び出しは、クラスごとに解決して union にする（`(x ? [1] : (1..2)).each { }` は `Range[Integer] | [1]`）。Tuple の `each_slice(n)` は最後の短い slice を `nil` で埋めずに別の Tuple として yield する（`[1, 2, 3].each_slice(2)` は `[1, 2]` と `[3]`）。分解して受け取る block parameter では足りない位置が `nil` になる
- local / ivar の配列への `<<` / `push` などの追加は、method 本体で1回だけ走る位置なら要素数を保った Tuple（`@items = []` の後の `def add = @items << 1` は `[1]`）、block / loop の本体では何回走るか分からないので Array にする。その method で代入していない ivar も local と同じく、block の走査回数に依存しない。要素型がまだ分からない（`untyped` を含む）Array に `<<` / `push` / `unshift` / `insert` / `concat` で追加しても `untyped` は残し、追加した要素だけの Array として確定させない（block の引数が呼び出し側の型で決まる場合、その型で本体を推論し直す）。`reduce([])` / `each_with_object([])` の空の初期値は「要素がまだない」配列で、要素が不明な配列とは区別する。block 内で別の block を呼んだ後の合流でも空のまま保つ。逆に `list += x` の `x` が不明なら、`list` の要素に `untyped` を加え、要素がまだない配列としては扱わない。`ids |= other` などの配列の演算子代入は、`other` の要素がまだ決まらない他の method の戻り値でも配列のまま参照を要素に残し、統合後に解決する。`concat` の引数がまだ決まらない他の method の戻り値（多重代入で取り出したその一部を含む）なら、`push(*x)` と同じく要素型を遅延参照として残し、戻り値が分かってから展開する。
- 静的に名前を求められる `alias` / `define_method` / `attr_*`（Record / Tuple と小さな整数 literal の範囲（`(1..3).each`）の静的 iterator 内で束縛された属性名、静的に判定できる `next if` / `next unless`、束縛やDSLに影響しない条件付き代入を含む。receiver上でiterator methodが上書きされている場合は展開しない。生成 writer の戻り値は引数型に一致し、代入値は対応する reader にも反映。class body に直接書いた `define_method(:name) { |x| ... }` の block は `def` と同じく呼び出し元の引数型で推論し直す。名前を静的に求められない `define_method` を含むクラスは、計算された `include` と同じくメソッドの有無を証明できないとして `missing_method` を出さない）。self に対する attr_writer の呼び出し（`self.conn = nil`）は `@conn = nil` と同じく ivar の型に含める。class method の本体の最上位で `define_method` を呼ぶマクロ（`def self.flag(name) = define_method("#{name}?") { ... }`）は、class body でリテラル引数を渡して呼ぶと（`flag :admin`）、呼んだクラスにそのメソッドを定義する。block 内の self 呼び出しは呼んだクラスのメソッドで解決し、別ファイルのマクロも全ファイルの統合後に展開する。必須位置引数以外を持つ block と、条件付きで呼ぶ `define_method` は対象外 /
  `Struct.new` / `Data.define`（`=` と `||=` の定数代入。位置引数・キーワード引数の `new` 呼び出しからmember型を推定。作ったクラスの superclass は `Struct` / `Data` で、その `new` は RBS の class factory ではなく instance を作る） / `Forwardable` / `send` / `const_get`

実行時にしか決まらない名前、object identity、method surface は推測せず `untyped` にする。
`dup` などのidentity methodをsource側で上書きしている場合は、built-inのidentity fallbackよりsourceの戻り値を優先する。
型の深さ・union・collection shape には上限がある。

## 型情報ソース

### RBS

- `.rbs` の自動発見、stdlib の lazy load（メンバーの型に書いた相対名は宣言の名前空間から完全名にする。`URI.parse` の `FTP` は `URI::FTP`）、直接実行される文字列リテラル `require` のsource orderに応じた stdlib feature RBS の読み込み（`io/console` など slash 区切りfeature名も対応）、generic、overload、interface、alias。stdlib feature が core class に追加し core RBS にないメソッド（`pp` の `Kernel#pretty_inspect`、`abbrev` の `Array#abbrev`、`shellwords` の `String#shellescape` など）は、その `require` より後に実行される呼び出しだけで解決する。`shellwords` の `String#shellescape` / `String#shellsplit` は RBS stdlibを使えない場合も補う。メソッド本体内のリテラル `require` は同じメソッド内の後続呼び出しにだけ適用する。class / module / singleton class body内の `require` は、singleton `require` の再定義や動的な `send` / `eval` がある場合はロード済みと推定しない。メソッド内の条件分岐の本体・block / lambda・rescue 内の `require` と動的な `require` もロード済みと推定しない。トップレベルの `require` 再定義ではfeatureを読み込まず、`require` のsource定義やaliasがある場合はメソッド本体内のrequireも推定しない。feature の RBS の `manifest.yaml` が依存する feature も一緒に読み込む（`yaml` は `psych` の `Object#to_yaml` を含む）。Rails アプリは起動時に stdlib feature を読み込むため、stdlib feature が core class に追加するメソッドを `require` なしでも未定義として報告しない
- inline RBS（`#:` / `# @rbs`）の単一・複数行宣言、block signature、type alias。`#:` の後が型として最後まで読めないコメント（rdoc の `#:nodoc:` / `#:yield:`）は型注釈として扱わない。明示したシグネチャのメソッド型パラメータ（`[T < Bound]`、Sorbet の `type_parameters`）は、推論では `untyped` として読み、出力では名前と bound を保つ。クラスの型パラメータは `#: [out Elem]`、`# @rbs generic T < Bound`、Sorbet の `type_member(:out) { { upper: Bound } }`、`.rbs` から読み、出力のクラス宣言は `unchecked` / variance / bound / default を宣言どおりに保つ（RBS は型パラメータの異なる再宣言をエラーにするため）。Sorbet の `extend T::Generic` は出力しない。宣言されたジェネリックなクラスの `new` は `initialize` の引数から型引数を決め（`Box.new(1)` → `Box[Integer]`）、ユーザーの `.rbs` がメソッド型パラメータ付きで宣言したメソッドは、同じファイルの source 定義があってもその宣言で呼び出しを解決する。ジェネリックなクラスの中の `#:` / Sorbet `sig` / RBI に書いたクラス型パラメータ名は型変数として読み、`Box[Integer]` などの型引数で置き換える。inline シグネチャに短く書いたクラス名は、そのクラスの中で宣言した名前なら短いまま、外側の名前空間の名前なら完全名で出す（compact な宣言では RBS が外側の名前空間を探さないため）。`# @rbs!` で埋め込んだ宣言と、`# @rbs type name = ...` / `#: type name = ...`（`#|` で複数行）の型エイリアスは推論で読み込み、出力のクラス本体に書いたとおりに出す。Sorbet の実行時モジュール（`T::Sig` / `T::Helpers` / `T::Generic`）は Tyda が補う宣言として扱い、出力しない。戻り値の型が分かる Proc / lambda は `(^(?) -> R)`（引数がなければ `(^() -> R)`、必須位置引数だけの lambda は `(^(untyped, untyped) -> R)` と引数の数を保ち、RBS の必須位置引数だけの proc 型は `(^(Integer) -> String)` と引数の型も保つ）と出し、union の中の複数の proc は戻り値を union にした1つの proc 型にまとめる。`method(:x)` / `instance_method(:x)` の値は呼び出しの型を保ったまま `Method` / `UnboundMethod` と出す（RBS の proc 型は proc しか受け付けないため）。必須位置引数だけの lambda リテラルは、`call` された引数と戻り値の型で出す（`DOUBLE = ->(x) { x * 2 }` を `DOUBLE.call(3)` で呼ぶと `DOUBLE: (^(Integer) -> Integer)`）。ivar に入れた lambda の `call` は、その lambda の戻り値を返す。明示シグネチャのない source メソッドの必須位置引数は、読み出しがすべて戻り値に流れるなら型パラメータ（`[X] (X x) -> X`）として出し、ほかにもメソッド呼び出しなどで使うが戻り値にも流れるなら呼び出し元の型を bound にする（`[X < A | B] (X x) -> X`、呼び出し元がなければ `untyped` のまま）。型パラメータ名は引数名の頭文字にし、頭文字が重なる引数同士は区別できる最短の先頭文字列か snake_case の各語の頭文字（`[De, Da] (De details, Da data)`、`[UI, UN] (UI user_id, UN user_name)`）、それでも区別できなければ番号を付ける。block の戻り値は `return` を名前として同じ規則で付け（通常は `R`）、クラスの型パラメータと重なる名前には番号を付ける。型パラメータにした引数を持つメソッドの呼び出しは、全呼び出し元の union ではなくその呼び出しの引数の型を literal のまま返す（`id("x")` → `"x"`）。代入し直す引数、block 引数と同名の引数、条件・`case`・パターン・型や等値の判定で絞り込む引数は対象外にし、戻り値の型パラメータ以外の部分は呼び出し元から決めた精度を保つ。`yield` にそのまま渡す引数は block の引数と同じ型パラメータにし、block の戻り値をそのまま返すメソッドは block の戻り値も型パラメータにする（`[X, R] (X x) { (X) -> R } -> R`、`def lock = yield` → `[R] { () -> R } -> R`）。`call` の receiver としてだけ読む引数は呼ぶ proc とし、`call` の引数の型を proc の引数の型、戻り値に流れる呼び出し結果を型パラメータにする（`def apply(f, x) = f.call(x)` → `[X, R] ((^(X) -> R) f, X x) -> R`）。`call` を持つ任意の object を渡せるため、proc 型にするのは呼び出し元がすべて proc を渡すか呼び出し元がない場合だけにする。その呼び出しは渡した proc がその引数で返す型を返す（`run(->(v) { v + 1 })` → `Integer`）。自分の block を `&block` でそのまま渡すメソッドは、渡し先が block の戻り値を返すなら同じ block の戻り値を返す（`def run(&block) = invoke(&block)` → `[R] { (Float) -> R } -> R`、渡し先が後に定義されていても解決する）。先頭近くの `return x unless block_given?` は block なしの呼び出しの戻り値として使う
- `self` / `instance` を call site の受け手へ解決する factory 型

### Sorbet（実験的）

`sorbet/config` がある project で、`sig`、`T.let`、`T::Struct`、`T::Enum`、`.rbi` と
対応する comment extension を読み込む。RBS と同じ安定性や網羅性は保証しない。
`&blk` に対応する sig param の `T.proc...` はメソッドの block 型（`{ (Integer) -> String }`）、
`T.nilable(T.proc...)` は省略可能な block（`?{ ... }`）として扱う。

## Diagnostics

型推論が主であり、diagnostics は補助である。権威ある宣言に対する確実な不一致だけを報告する。

| 種類 | 既定の severity | 方針 |
| --- | --- | --- |
| `argument_type_mismatch` | error | 宣言 param と actual が確実に不一致のときだけ。明示された型パラメータの bound（`.rbs`、インライン RBS、`# @rbs generic`、Sorbet の `type_member { { upper: } }`）を超える引数も対象にし、bound 付きクラスの `new` は `initialize` の宣言と比べる。推論した bound は呼び出し元によって変わるため対象外。分岐内のインスタンス変数や `File.exist?` で確認したパスも、その分岐で絞られた型で判定する。Union receiver は各候補型の権威ある署名で調べ、不一致の候補型を message に含める |
| `return_type_mismatch` | error | inline RBS、`@rbs`、Sorbet `sig`、外部RBS/RBIの戻り値型と、メソッド本体の到達可能な返却型が確実に不一致のとき。`untyped` や未解決型を含む不確かな結果は報告しない |
| `arity_mismatch` | error / experimental | Union receiver は候補型と権威ある署名が分かる場合に、引数個数・必須キーワードの不一致を候補型ごとに報告する。ソース定義の `initialize` を標準の `Class#new` 経由で呼ぶ場合は必須引数の不一致を error にする。祖先解決では `::` による絶対指定を保つ。`Struct.new` 由来の constructor は member の省略を許し、上限超過だけを報告する。`Data.define` 由来は、member 名が静的に分かり独自 `initialize` がない場合に限り、必須 member 数と位置・キーワード引数の規則で判定する。それ以外は `TYDA_EXPERIMENTAL_CHECKS=1` のときだけ |
| `missing_record_key` | warning | 形状が分かる非空 record のすべての候補にリテラルキーが存在しないとき。空 record は動的な `to_h` の推論結果と区別できないため対象外。`Hash#merge` の引数が `untyped` や未解決型なら、結果を動的な Hash として扱い対象外。record のキー存在確認後は既知のキーへ絞り、`[] ||= ...` 後の同一 receiver・key も既知として扱う。同じrecordを位置引数またはキーワード引数でblock付き呼び出しに渡した場合、calleeがyield前に変更できるため、そのblock内のチェックは対象外。`Hash#[]` は `nil` を返すため warning にする |
| `missing_method` | warning | receiver が既知 class / singleton、または `nil`（`NilClass`）で、その method surface と祖先が完全に既知のときだけ。遅延型はcall siteのsingleton dispatchを保って解決し、class instance variable と instance variable を混同しない。Union receiver は各候補型で欠けている method を報告し、instance variable の集約型に含まれる `nil` も候補にする。安全 navigation の `nil` は候補から除く。bare `Object` / `Class` / `Module`、plugin が解決する method、既知の class-body DSL は対象外。Concern の `class_methods` 内は includer の singleton surface も確認する。ActiveRecord 系ではDBスキーマや宣言RBIから動的なカラム属性を確認できない場合も対象外。モデルのクラスメソッド（class body と Concern の `class_methods` を含む）は Rails / gem の API を部分的にしか持たないため、宣言 RBI がない限り対象外。未知の class macro に渡した名前とキーワード（`attr_encrypted :token` の `token` / `token_changed?`、`jsonb_accessor` のキーなど）、Concern や親クラスにソースで定義された macro のリテラル引数と symbol の既定値、`attribute` の生成メソッド、relation の `select("... AS name")` の別名、実行時に計算した module の `include`（Devise の modules を含む）、ソースにクラス定義のないテーブル名由来のモデルも対象外。実行時にクラスを広げる普通の Ruby も扱う: mixin hook（`def self.included(base)` / `extended` / `prepended`）の `base.send(:include, M)` は `base.include M` と同じく module を加え、`base.extend self` は hook を持つ module 自身を加える。それ以外の `base` の使い方（`base.class_eval`、`base.send(:define_method, ...)`、計算した module の mixin、`base` を別の呼び出しへ渡すなど。`base.name` / `base.respond_to?` などの参照は除く）があれば、その hook が動くクラスは対象外。method 本体や block の中で定数に書いた `Foo.include M` / `Foo.send(:include, M)` は top level と同じく `Foo` に module を加える（別ファイルで定義した定数は全ファイルの統合後に解決し、module が実行時に計算されるなら `Foo` は対象外）。ソースで定義した class macro（class method、または extend した module の method）を class body から呼ぶと、本体の self への静的な `include` / `extend` / `prepend`（`send :include, M` を含む）のうち、呼ぶたびに必ず実行されるもの（本体直下の文で、それより前に `return` を含む文がないもの）だけを呼んだクラスに加える。条件付きの mixin があるか、本体（block を含む）が `class_eval` / `define_method` / `attr_*` / `alias_method` / 既知の class-body DSL / 計算した module の mixin を呼ぶか、そうした source macro を呼ぶなら、呼んだクラスは対象外。`ActiveRecord::Relation` は持たない method を model class に転送するため、relation 自体と relation に mixin された module の method も対象外 |
| `unresolved_constant` | information | receiver 文脈で未定義と証明できるときだけ |

Unknown、`untyped`、動的な record key、開いた `method_missing` 面、未解決の祖先は誤検知を避けて沈黙する。Union の候補型を名前付き class に解決できない場合、引数型チェックはその呼び出し全体を Unknown として扱う。戻り値の判定では `return` / 末尾式 / 分岐 / loop の到達可能な返却型を使い、到達不能な末尾や `bot` は不一致に含めない。
同名の instance / singleton method がある場合、parameter 参照は定義元の dispatch 種別に一致する署名だけで再解決し、反対種別の署名は流用しない。定義元の種別を証明できない局所 singleton method の parameter は Unknown として扱う。
`respond_to?(:method)` の静的な true 分岐は通常の `if` と modifier `if` の両方で診断時にも反映する。独自の responder や `untyped` は Unknown のまま型を絞らない。
詳細は [incomplete-code-policy.md](incomplete-code-policy.md) を参照する。

診断を一行だけ抑制するには、対象式の行末に `# tyda: ignore` を置く。特定の種類だけを
抑制する場合は `# tyda: ignore[missing_method]` のように診断 code を指定できる。現在の
code は `missing_method`、`argument_type_mismatch`、`arity_mismatch`、`missing_record_key`、
`unresolved_constant` などで、CLI・LSP・Playground で同じ書式を使う。コメントは同じ行の末尾に
置いた場合だけ有効で、単独行のコメントが次の行へ影響することはない。対応する診断がない
ignore は `unused_ignore` warning になり、診断が解消したあとに不要な抑制を見つけられる。

`--diagnostics` の JSON Lines 出力は実行間で byte-identical になる。ファイルは
辞書順の走査順（CLI に明示的に渡したパスはその順序を保つ）、ファイル内の各行は
position 順（line/column 昇順）で並ぶため、複数回実行した出力をそのまま diff できる。

### 型カバレッジ

`--coverage` は、compact scan が記録した推論サイトを最終 workspace registry で再解決し、
宣言スロットと合わせて決定的な JSON として出力する。各参照サイトは、workspace 全体を merge・
解決したあとに hover が表示する型で数える。ファイル単体の解析で解決できなかった定数参照と、
走査時点では遅延参照（後方や別ファイルで定義された method の戻り値、ivar など）のまま `typed`
にならなかったサイトは、merge 後の registry で RBS 出力と同じ遅延参照の解決を通して改めて分類する。
分類は上がる方向だけに変わり、method 呼び出しは解決後の receiver が `typed` でなければ
`unknown` のままである。遅延参照を持つサイトは coverage 実行でだけ保持し、そのうち格上げの
余地があるものだけを残す。通常の RBS 出力ではサイトを保持しないため、明示的に指定した実行だけが
この追加コストを負う。

宣言と参照は意味の違う単位なので、レポートでは分母を分ける。

- `declarations`: RBS 出力に出る method の parameter / return と instance variable。Ruby source の
  `def` に加えて、source の DSL 呼び出しが定義し RBS に出る method（`def_delegators`、`serialize` の
  accessor など）も数える。外部 RBS だけの宣言と、RBS 出力に出ない生成 method（schema の column
  accessor など）は含めない
- `references`: 推論中に観測した `value` / `method_call` / `constant_reference`

各グループと種別には次の三段階を出力する。

- `typed`: 型が確定し、入れ子の型にも未解決 marker がない
- `untyped`: サイトは解析経路に結び付いているが、型が `untyped` または deferred
- `unknown`: receiver や constant の結び付き自体を確立できない

同じサイトを複数回走査した場合（RBS の block を宣言の型なしと型ありで 2 回走査する、遅延参照の
受け手が解決してから method を再走査するなど）は、hover と同じく型の付いた走査の結果を数える。
遅延参照の再解決があるため、method の本体がたまたま再走査されたかどうかで数え方は変わらない。

型構造が極端に大きい、または深い場合は、報告処理の上限を超えたサイトを安全側に `untyped`
として扱う。これにより coverage の計測自体が入力によって無制限に膨らまないようにする。

`type_coverage_percent` は `typed / total`、`tracking_coverage_percent` は
`(typed + untyped) / total` である。型が `String` から `Integer` に変わるような、両方とも
`typed` の精度差はこのレポートでは扱わない。Performance workflow では既存の全 subject を
base/head の同じ release binary で一度ずつ解析し、解析ファイル数の減少、`typed` / tracked
サイトの減少、`unknown` の増加を失敗として検出する。`untyped` の増加は警告として結果 JSON
と CI log に残す。Perf と同じ matrix 内で実行するため、追加の Rust build や PR comment は発生しない。

### 型の由来 trace

`tyda trace <paths>` は RBS の代わりに、出力される各宣言の型がどのコードから決まったかを JSON Lines で
標準出力に書き出す。`-o <FILE>` を付けると FILE に書く。ここでの宣言は型を持つ method・instance variable・
定数で、RBS の宣言 1 つにあたる。1 行が 1 宣言で、各行は `id` から始まり、`id` は `Foo#bar`（instance method）、
`Foo.bar`（singleton method）、`Foo@ivar`、`Foo::CONST` の形をとる。

- `type`: RBS 出力と同じ宣言文字列
- `origin`: 宣言の由来。`ruby_source`、`rbs_inline`（`#:` / `# @rbs`）、`sorbet_sig`、`rbi`、
  `rbs_file`、`synthetic_dsl`（plugin / framework が生成）、`source_dsl`（Ruby source の DSL 呼び出しが生成）
- `file` / `line`: 宣言の位置
- `body`: 全体解決の前に method 本体が返していた型。未解決の参照を `<Foo#bar>`、`<@ivar>`、
  `<param 0>` のように残す
- `deps`: 型を決めるときに読んだ宣言。`body` に残る参照、本体の推論中に戻り値を読んだ method、
  確定した registry で `body` を解決し直したときに読んだ method、呼び出し元が渡す引数・block の型が参照する
  宣言、自分の引数をそのまま渡す呼び出し元 method
- `callers`: 引数の型を渡した呼び出し箇所（`file` / `line` / `in` / 引数の型）
- `writes`: instance variable への代入箇所。ivar の `type` は method から見える型で、`initialize` の引数を
  代入した ivar は呼び出し元が渡す型になる。多重代入は `<<param 0>.split>[1]>` のように分解元を残す

出力されない依存先（外部 RBS、RBI、生成 DSL method、見つからない参照）も、参照された分だけ
`rendered: false` や `kind: "unresolved"` のレコードとして出力する。

出力は決定的で宣言の順に並ぶため、2 回分の trace は通常の `diff` で比べられる。

`tyda why <id> [FILE]` は trace file（`tyda trace` の出力）を読み、その宣言から依存を末端まで辿って、
各宣言の位置・呼び出し行・代入行のソースを木で表示する。FILE を省略すると標準入力から読むため、
`tyda trace . | tyda why 'Foo#bar'` とつなげられる。`id` は宣言 ID の末尾だけでもよい（`#summary`、
`@price`）。一度表示した宣言は `(see above)` で示す。木全体の宣言が 200 件以内なら全部表示し、超える場合は
合計が 200 件を超えない段まで表示して、残りの宣言の件数と段数を最後に示す。呼び出し元と代入は宣言ごとに 5 件まで表示し、
残りの件数を添える（trace file には全件が入る）。型の変化を調べる手順は [development.md](development.md) の
「推論の変化を調べる」を参照する。

記録は `tyda trace` の実行だけが行う。指定しない実行では各記録箇所が 1 回の atomic 読み取りで
終わり、追加の状態を持たない。
同じ入力なら trace は byte 単位で一致する。gitlab 全体では解析時間が約 1.4 倍になり、
出力は約 54MB になる。

## Rails / gem DSL

Rails の ActiveRecord、ActiveModel、ActiveSupport、ActionController、ActionMailer、ActiveJob、
routes、schema と、主要な gem plugin を扱う。対応 gem の正本は `src/inference/plugins/` であり、
個別 gem の一覧をこの文書に重複して持たない。

- schema / `attribute` / relation から model の型を補う。migration と schema の `t.column name, type` も型引数を読み取り、単純な `column IS NOT NULL` check constraint は非 nullable として扱う
- `db/schema.rb` も `db/structure.sql` もない project では、`db/migrate/**/*.rb` を version 順に再生して table と列を組み立てる。読むのは `change` / `up`（古い `def self.up` を含む）で、`down` は読まない。`create_table` / `change_table` の block（`t.string` などの型 method、`t.column`、`t.references` / `t.belongs_to`、`t.timestamps`、`id:` / `primary_key:`）、`add_column` / `remove_column` / `rename_column` / `change_column` / `change_column_null` / `change_column_default`、`rename_table` / `drop_table`、`add_reference` / `add_timestamps` とその逆操作を反映し、nullable の決め方は schema と同じ（`null: false` か `default:` があれば非 nullable）。`t.timestamps` は `ActiveRecord::Migration[5.0]` 以降だけ既定で非 nullable とする。反映するのは確実に分かる変更だけで、条件分岐・loop・`rescue` の中や `return` の後の文は「実行されなかったかもしれない」として前後の状態を合流し、型が食い違う列は `untyped` にする（全列が分かっている table に無い列や、存在しない table への条件付きの文は、実行されたなら例外になるので反映しない）。読み取れない文は推測せず、影響範囲を `untyped` にする: 生 SQL の `ALTER TABLE` は列の型・列の集合・table 名を変えうる action（`ADD COLUMN`、`ALTER COLUMN ... TYPE`、`RENAME`、`ATTACH PARTITION` など）や読めない action があればその table、動的な列名の削除・変更はその table、解析できない SQL・定義が見つからない helper 呼び出し・動的な名前の `drop_table` / `rename_table` は全 table。table 名だけが動的な列操作（`[Board, Role].each { |m| change_column m.table_name, :position, :integer }`）は、その列を持つすべての table に「実行されたかもしれない」として合流する。列名が動的な `change_column_default` / `change_column_null` は型を保ち、その table の default / NOT NULL の情報だけを捨てる。`INSERT` / `UPDATE` などデータだけを変える SQL と、列を変えられない SQL（transaction 制御、`LOCK`、`ANALYZE` / `VACUUM` / `REINDEX`、`REFRESH MATERIALIZED VIEW`、`COMMENT ON`、`GRANT` / `REVOKE`、`ALTER INDEX`、sequence の DDL、`CREATE EXTENSION`、function / trigger の作成、`WITH ... SELECT`）は型を保つ。`ALTER TABLE` の action のうち `SET DEFAULT`（式に `NULL` を含むものと動的な式は default を消すとみなす）/ `SET NOT NULL` と、constraint・trigger / rule・row level security・owner・storage / statistics・tablespace などの設定は型を保ち（table 名が動的でも、すべての action がこれらなら何も変えない）、`DROP DEFAULT` / `DROP NOT NULL` はその列を nullable にする。`execute(relation.to_sql)` のように SQL 引数全体が receiver 付きの引数なし `.to_sql` なら、Rails で `to_sql` を持つ Arel / Active Record の relation が組み立てる query かデータ変更とみなし、型を保つ。SQL は quote・comment の中の `;` では分けない。生 SQL は型を足さず `untyped` にするだけなので、多めに読むのは安全で、読み飛ばすのはどの DB でも同じに読める箇所だけにする: backslash を含む quote（MySQL の文字列や PostgreSQL の `E'...'` では `\'` が quote を閉じない）は SQL 全体を不明とし、`--` は直後が空白か末尾のときだけ comment とし、`#`（MySQL だけの comment）は文として読み、一方の DB だけが comment とみなす箇所で quote や comment が始まれば SQL 全体を不明とする。MySQL が実行する `/*! ... */`・`/*!50100 ... */`・`/*M! ... */` の中身は文として読み（中身に quote があれば SQL 全体を不明とする）、PostgreSQL は block comment を入れ子にするので、comment の中に `/*` があれば SQL 全体を不明とする。dollar quote（`$$ ... $$`）を飛ばすこと、`--` を常に comment とすること、backtick を quote とみなさないこと、`/*! ... */` を comment として捨てることは、Gemfile / Gemfile.lock の DB driver が `pg` だけの project に限る（それ以外では `;` を含む backtick の範囲も SQL 全体を不明とする）。埋め込み式（`#{...}`）の値は 1 つの値か名前とみなす。`CREATE VIEW` は列が不明な relation を作り、`DROP VIEW` / `ALTER VIEW` はその relation だけを `untyped` にする。`DO` block と、table / index / view 以外への `CASCADE` 付き `DROP` は全 table を `untyped` にする。class 内で定義した helper と、class が `include` / `prepend` する module の instance method は本体を展開して読む。module は migration 先頭の literal な `require` / `require_relative` が指すファイルと Rails の autoload の配置（`lib/`、`app/*/`、`app/*/concerns/`）から探し、その名前の module を定義しているファイルだけを使う（module 自身の `include` も同じ規則でたどる）。どの定義を使うかは Ruby の method 探索順に従い、見つからない module があればそれより後ろの module の method は使わない。helper に literal（symbol / string など）を渡したとき、helper がその引数を再代入しなければ、引数を table 名・列名として読む箇所はその literal になる。literal 配列の splat（`*%i[a b]`）は要素を並べた引数として読む。`with_options(hash) do ... end` の中の文は hash を既定の option として読み（明示した option が優先）、hash が literal でなければ中で作る列を `untyped` / nullable にする。method 内の literal なパスの `load` は読み込むファイルの top level を同じ規則で読み、ファイルが見つからなければ全 table を `untyped` にする。gem が追加する文は gem ごとの表で扱う: strong_migrations の `safety_assured` は block をそのまま読み、Gemfile / Gemfile.lock に scenic があれば `create_view` は列が不明な relation を作り、`update_view` / `replace_view` はその relation を `untyped` にし、`drop_view` は relation を消す。知らない列があり得る table（動的な名前での列追加、生 SQL による変更など）の model は method 一覧が完全とはみなさず、`missing_method` を報告しない。`t.references` は列だけを作り、association reader は作らない。dump がある project では dump だけを読み、migration は読まない
- ActiveRecord の `datetime` column / attribute は time zone aware な `ActiveSupport::TimeWithZone`、ActiveModel の `attribute :x, :datetime` は `Time` とする。`create_table` の暗黙の主キーは `id:` / `primary_key:` に従い（`id: :uuid` は `String`、`id: false` は列なし）、`created_at` / `updated_at` は `t.timestamps` がある場合だけ追加する。PostgreSQL / MySQL の native 型（`serial` / `bigserial`、`inet`、`interval`、`money`、range 型など）も Rails の cast 型に対応付ける。namespace 内の model は Rails の `table_name` 計算（外側の module や abstract な基底 class の `table_name_prefix`、外側 model の単数 table 名、STI）で table と対応付ける。source の `belongs_to` や `def` は schema の列・外部キーから生成した reader を置き換える（戻り値が `untyped` のままの定義は列の型を残す）。ファイルごとに推論する CLI でも、model 本体の `serialize` などの DSL や同じファイルで定義したマクロが置き換えた reader を別ファイルから読むと、統合後に置き換えた側の型を読む。`def` で置き換えた reader と concern が置き換えた reader は、model 自身のファイルと同じ規則で読む（concern が置き換えた reader はまだ列の型のまま）。同じ class で列の reader / writer / predicate を `def` した場合、引数の型はその定義と呼び出し側から決め、生成した method の列の型は使わない。`super` は生成された列 method の型を返し、`self[:col]` / `attributes["col"]` は列の型を読む。`normalizes` / Active Record の `encrypts` は既存 attribute を修飾するだけで accessor を定義しない。class macro が列の reader を置き換えたとみなすのは、置き換えが分かっている gem macro（CarrierWave の `mount_uploader` / `mount_uploaders`）の第1引数と、ソースで定義された macro が本体で accessor を定義しうる呼び出しに渡す引数（`mount_uploader(field, uploader)`）とその symbol 既定値だけである。引数は位置で束縛するパラメータに対応づけ、そのパラメータが渡る呼び出し先でも同じ位置のパラメータだけを調べる（splat の後など位置が分からない引数はすべてのパラメータに届くとみなす）。`define_method` の block は定義したメソッドの本体なので、その中の呼び出しは数えない。accessor を定義しうる呼び出しとは、置き換えが分かっている gem macro、`define_method` / `attr_accessor` / `class_eval` などの method 定義、同じ規則で引数を置き換えるソース定義の macro、定義の分からない呼び出しを指す。plugin が知っていて収集しない class body DSL（`validates_each` などの `validates_*`、`before_validation` などの callback）は、同じ名前の class method がソースで定義されていなければ、名前を受け取っても accessor を定義しない。名前を保存・検証するだけの macro（`nullify_if_blank :namespace`、`validates_each(*attrs)` だけに渡す macro、定義のない `validates_formatting_of :url`）では列の型を保つ
- `ActiveSupport::TimeWithZone` は `-` / `+` の overload（時刻との差は `Float`、数値や `Duration` との演算は `TimeWithZone`。gem_rbs_collection activesupport 8.1 に従い、`acts_like?(:time)` な `DateTime` との差も `Float`。プロジェクトや gem の RBS が class を宣言していればそちらを使う）を持ち、それ以外の method は `Time` の定義に委譲して `Time` の戻り値を `TimeWithZone` に置き換える
- `I18n.t` / `I18n.translate` は `String` を返す。ただし Active Support 同梱の `en.yml` で配列か部分木になる literal key（`date.abbr_day_names` は `Array[String]`、`date.formats` は `Hash[Symbol, untyped]`）はその型を返す
- Rails version は `Gemfile.lock` の `specs:` 直下の spec 行（`rails`、なければ `railties` / `activerecord`）から読む
- Concern、association（`belongs_to` / `has_one` の optional attribute hash を取る `build_*` / `create_*` / `create_*!` を含む。Rails と同じく model が include する生成 module に定義するので、model の `def` が上書きし、その `super` は生成した reader を呼ぶ）、scope、enum（plural map method、文字列キーを返すreader、静的に読めるHash/Array/`HashWithIndifferentAccess.new`定数mappingを含む）、delegate などの静的な DSL を展開する。`alias_attribute` は reader / writer / predicate を追加する。`structure.sql` の外部キー先は明示的な `self.table_name` も参照する
- `serialize` は `type:` がある場合だけその型を使い、型指定のないserialized attributeは `untyped` として扱う。schema の列に重ねた場合も、型指定の有無にかかわらず列の型ではなくこの型の reader / writer を宣言して置き換え、`self[:col]` も同じ型になる（class macro が列の accessor を置き換える場合も同じ）。明示されたsource/RBS methodは書かれた順に関係なく優先し、`serialize` の後に書いた `def` の `super` は `serialize` の型に届く
- ActionController の条件（`only:` / `if:` など）なしの `before_action` が、引数なしの self メソッドが falsy のとき `head` / `render` / `redirect_to` / `raise` で止める（`head :not_found unless entry`）場合、public な action の中ではそのメソッドを truthy として扱う
- ActionController の `tag` helper は、引数なしでは `TagBuilder`、生成したタグ名の呼び出しでは `String` として推論する
- `ActiveModel::Validator` / `EachValidator` / `BlockValidator` を継承する class（他の source class を経由してもよい）は、`options`（`Hash[untyped, untyped]`）、`kind`（`Symbol`）、`attributes`（`Array[untyped]`）と `validate` / `validate_each` / `check_validity!` / `prepare_value_for_validation` を持つものとして扱い、`missing_method` にしない。subclass で `def options` などを定義した場合はそちらが優先される
- ActiveRecord の `find` は単一 ID、ID 配列、複数 ID の overload とモデル／配列の戻り値を出力する
- ActiveRecord の relation API は model class の委譲、`ActiveRecord::Relation`、association の `CollectionProxy` で同じ表から戻り値を決める（receiver ごとに定義と戻り値を区別し、`CollectionProxy` の `delete` / `destroy` は削除した record の配列、`Relation` では model class へ委譲した結果、`<<` / `push` / `concat` は `CollectionProxy` だけが持つ。Rails version で追加された method は changelog の version 以降だけ解決する。`load` / `reload` は receiver、`to_a` / `records` は model の配列、`first_or_create!` は model、`ids` は主キー型の配列、`pick` / `minimum` / `maximum` はリテラル列名の列型または `nil`）。`unscoped` は block なしで relation を返し、enum は Rails 6.0 以降の `not_<value>` scope も持つ。relation に定義のない `Enumerable` と委譲された `Array` の method（`map` など）は、Rails と同じく読み込んだ record の配列として推論する。その配列に対する ActiveSupport の `pluck` / `pick` もリテラル列名の列型を読む
- association の対象 class は Rails の `compute_type` と同じく owner の namespace から外側へ解決する。polymorphic `belongs_to` の `*_type` / `*_id` は schema の nullability に従う
- `normalizes` の `with:` lambda を `normalize_value_for` の本体として扱い、`value` 引数の型から戻り値を推論する
- ActiveRecord model の `reflections` / `base_class` と instance の `readonly!` は既知 API として扱い、返り値は未解決なら `untyped` にする
- ActiveRecord model の `connected_to` は block の値を返す。literal block ならその block の値、メソッド自身の block を `&block` で渡すなら `yield` と同じ値になる
- ActiveRecord の `find_each` / `find_in_batches` / `in_batches` は block なしで enumerator（`in_batches` は `ActiveRecord::Batches::BatchEnumerator`）、block ありで `nil` を返す（Rails 7.1 / 8.0 の実装どおり）。model class がまだ分からない呼び出しも block の有無を覚えておき、統合後に同じ規則で解決する（別ファイルの model から始まる relation の連鎖 `Item.where(...).order(:id).find_each { }` も、受け手が決まるまで block の有無を保つ）
- StateMachines は `state_machine` reader、`<attribute>_name`（`Symbol`）、state predicate、event method（`can_<event>?`、`<event>_transition` を含む）を追加する。machine descriptor の内部 API は `untyped` にする
- Devise は `devise` に指定した module に対応する model instance method を追加し、`current_<scope>` はサインイン前に `nil` を返すため `Model?` にする。Paperclip は ActiveRecord model の `has_attached_file` から attachment reader を追加する。Rack::Attack が有効な場合、`Rack::Attack::Request` は `Rack::Request` の request method surface を継承する
- `config/routes.rb` から `*_path` / `*_url` helper を生成する。ActionDispatch の命名規則に沿って `namespace` / `scope`（`as:`、動的 segment）/ `resources` / `resource`（`as:`、`only:` / `except:`、`shallow`）/ `member` / `collection` / `new` / `concern` / `concerns` / `direct` を合成し、除外された action の helper は生成しない。`config/routes/*.rb` の `draw` は未対応
- ActionView helper の `dom_id` / `dom_class` と、Rails がどの値も escape した文字列にする `h` / `html_escape`（`ERB::Util`）は `String`、`truncate` と `number_to_*` / `number_with_*` は nil を受けると nil を返すため `String?`、`sanitize` は `ActiveSupport::SafeBuffer?` を返す。controller / helper / mailer の `t` / `translate` は scope の key で Hash などを返すため `untyped` にする。`can?` / `cannot?` は Gemfile に CanCanCan がある場合だけ `bool` にする
- ActionMailer の action は class method から `ActionMailer::MessageDelivery` を返し、`deliver_now` / `message` は別ファイルの mailer でも `Mail::Message` を返す。`Mailer.with(...)` は `ActionMailer::Parameterized::Mailer` を返し、その上の mailer action 名の呼び出しは `ActionMailer::Parameterized::MessageDelivery` を返す（どの mailer かは追跡しないため、既知の mailer action 名だけを受け付ける）
- Concern などの module 内の self call は、別ファイルで include するクラスの定義から戻り値を解決する（controller concern の `params.permit(...)` は `ActionController::Parameters`）
- view helper module（`*Helper`）の method は view でも実行されるので、view 自身が持つ `render` への self call は include する controller の `void` で決めず `untyped` にする。controller が自分で呼ぶ helper の method は controller の `render` として読む（`void`）。controller concern など `*Helper` でない module は従来どおり include する controller から解決する
- `Rails.application.configure` の block では、receiver のない呼び出しを application の `self` で推論する
- ActiveJob の `perform_later` と ActionMailer の `deliver_later` は Rails 7.0 以降 enqueue callback の中断で `false` を返し、`perform_now` は perform callback の中断で `false` を返す。Sidekiq の `perform_async` などは client middleware の中断で `nil` を返す。ActiveJob の判定は継承関係を優先し、名前が `Job` で終わることによる補完は superclass が未解決のクラスに限る（`Sidekiq::Job` を include するクラスや既知の ActiveRecord / controller / mailer の基底を継承するクラスは対象外）
- 副作用のために呼ぶ慣習のメソッド（Rails mode の `set_*` / `assign_*` と migration の `up` / `down` / `change`、`*Job` / `*Worker` の `perform`）は、戻り値の型が最後まで分からない（`untyped`）ときだけ `void` にする。収集時にすでに `untyped` を含む union（`untyped` と表示される）になっている戻り値も、同じく解決後に判定する（呼び先の定義が前でも後でも、そのメソッドの結果は同じになる）。収集時に未解決だった呼び出し（`nil` や代入する literal との union の一部、つまり `else` のない `if` や `self.x = c ? false : y.z` の形も含む）は、戻り値の解決後に判定する。値を返す証拠があるメソッドは、残りが分からなくても `void` にせず `untyped` のままにする。証拠は 3 つ: 名前が `?` で終わる（述語）、本体が戻り値の位置（`return` の後、本体や分岐・`rescue` 節の末尾）に `nil` 以外の literal か変数（local、引数、ivar）の読み出しを書いている（`return false` で抜けるメソッド、`rescue` で `true` を返す `perform`、末尾が `result` のメソッドなど）、同じファイルの receiver なしの呼び出しが戻り値を値として使っている（引数、代入の右辺、条件、hash の値など。文として書いた呼び出しと、`return` や末尾でそのまま返す呼び出しは数えない）。代入は副作用のために書くので、代入する値は数えない。解決して型が分かればその型を返し、呼び出し側（別ファイルの呼び出しや、親 class の `perform_now` が読む subclass の `perform` も含む）は同じ結果を読む。CLI と LSP の表示で同じ判定になる
- ActiveSupport の core extension は `active_support_core_ext`、時刻系は `active_support_time_ext` で有効化し、plugin の戻り値テーブルで補う。引数の型で戻り値が決まるもの（`Array#including` / `in_groups` など）は plugin が名前を宣言した呼び出しだけ引数を推論する。`String#to_date` などは空白だけの文字列で `nil` を返す。`humanize` などの文字列 inflection は、別ファイルの includer から解決した遅延 receiver でも Rails project では `String` を返す。`with_indifferent_access` は key を文字列にした `ActiveSupport::HashWithIndifferentAccess[K, V]` を返し、`Hash` の method をその型引数で解決する
- Grape、GraphQL-Ruby、Devise、Doorkeeper、Sidekiq、Draper、AASM、CanCanCan などを plugin で補う。gem が生成しないメソッドは追加しない（GraphQL の `field` と resolver / mutation の `argument`、AMS 0.10 の serializer の association、Kredis の writer）
- Rake が有効な project では、`String#ext` / `String#pathmap` の戻り値を `String` として扱う。Gemfile の引数なし `gemspec` は root の唯一の `*.gemspec` の gem 名も宣言済み gem として扱う
- GitLab in-tree の Presenter / CurrentSettings / Metrics / EE 拡張を検出する
- Redmine の `acts_as_*` など、ライブラリ内部の実行時登録は展開しない。必要なら手書き
  `.rbs` / `.rbi`、または生成済み定義を入力する

## LSP / Playground

LSP は TypeProf VSCode 拡張が期待する起動・version・request 契約に対応する。

- incremental text sync（full change も受理）
- Hover、CodeLens、definition、typeDefinition、completion
- method hover は呼び出し形に合う RBS overload を選び、推論済みの引数・戻り値から generic と block 型を具体化する。型の精度は CLI / CodeLens の RBS と揃え、型引数は signature に代入して別に表示しない。あとで解決する引数（parameter や未解決 receiver の呼び出し結果。nil / truthy guard で絞った値も含む）は、受理する overload の戻り値が `nil` 以外で食い違うなら `untyped` にする（`["e"] * n` は `String` と決めない）
- block parameter の hover は、呼び出し側の型で本体を推論し直した結果を使う（`def run(xs) = xs.each { |x| x }` を `run([1])` で呼ぶと `x` は `Integer`）。同じ範囲に最初の解析の `untyped` と型付きの結果があれば型付きのほうを表示する
- Playground は入力中の Ruby とユーザー RBS を debounce 解析し、RBS の変更も同じ hover / diagnostics に反映する
- CodeLens は LSP と Playground で、クラスやモジュールの外にある未注釈の `def` にも推論シグネチャを表示する
- completion は LSP と Playground で同じ判定と候補を使う。`recv.` / `recv&.` は推論した receiver 型のメソッド、`Foo::` はネストした定数（`Math::PI` など RBS の宣言も含む）、`send(:` / `try(:` はメソッド名を補完する。receiver 型は補完位置を未定義メソッドの呼び出しに置き換えて推論するので、`User.new(1).`、`[1, 2].`、`(a + b).`、行頭の `.` で続くチェーン、`x&.`（nil を除く）でも通常の呼び出しと同じ型になる。`pu` や `Us` のような receiver なしの識別子では、ローカル変数、self のメソッド（private を含む）、字句スコープとトップレベルの定数（RBS のクラス・モジュール・定数も含む）、キーワードを補完する。コメントや文字列の中、`def` のメソッド名では補完しない。明示した receiver では private メソッド（`initialize`、`Kernel` の module function、RBS の `private` 節で宣言した `Class#inherited` など）を出さず、`self.` と `send(:` では出す。module の特異メソッドには `Class` のメソッド（`new` など）を出さない。メソッド候補は継承の近さ（受け手のクラス、include した module や親クラス、`Kernel` / `BasicObject` の順）で並べ、各層の中では `!=` や `[]` などの記号のメソッドを後ろに置く。union の receiver では各型でいちばん遠い位置を使う。候補の右には定義元のクラスを表示する（LSP は `labelDetails.description`）
- Playground の Ruby エディタは Monaco の基本的なカーソル移動・編集、行操作、Find を有効にする。macOS の `Command+Backspace` は行頭まで削除、`Shift+Command+K` は行削除、`Command+F` はエディタ内検索
- diagnostics の publish と workspace refresh
- CLI と共通の `WorkspaceState` / query backend
- Playground の複数行選択を `Ctrl+/`（Windows/Linux）または `Command+/`（macOS）で Ruby 行コメントに切り替え

Playground は同じ LSP 表示経路を wasm で実行し、Ruby と手書き RBS の結果をブラウザで確認する。
右上の `Examples` メニューから、配列・Tuple・mixin・RBS などの短いサンプルに切り替えられる。
サンプルのソースは末尾改行一つで統一する。
Ruby エディタを主領域として PC / 横長画面では左、狭い画面（768px 以下）では上に置き、RBS は補助領域として右または下に配置する。エディタ内の長い行は折り返し、横スクロールは使わない。動的viewportとSafe Area insetにも対応する。

## 主なコマンド

~~~bash
cargo run -- <path>                         # RBS
cargo run -- --diagnostics <path>           # JSON Lines diagnostics
cargo run -- --coverage <path>              # JSON type coverage
cargo run -- trace <path> > trace.jsonl     # where each type came from (JSON Lines)
cargo run -- trace <path> | cargo run -- why 'Foo#bar'   # tree of the code a type came from
cargo run -- --lsp                          # LSP server
cargo run -- mcp                            # MCP server for AI agents
cargo run -- --include-synthetic-dsl-methods <path>
mise run dev                                # playground
~~~

MCP の client 設定と `infer_type_at_position` の入力・出力は [mcp.md](mcp.md) を参照する。

開発・拡張の手順は [development.md](development.md)、テストの追加方法は
[testing.md](testing.md) を参照する。
