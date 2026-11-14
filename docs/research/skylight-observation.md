# SkyLight による観測の検証（M1.5）

2026-11-14〜15、macOS 26.2、SIP 無効、ディスプレイ 1 台、Space 1 つ。

AX で行っていた観測（ウィンドウの発見・破棄・最小化・種別）を SkyLight に移せるかを、fixture の自分のウィンドウだけを使って確かめた。結果は [platform-policy.md](../design/platform-policy.md) と [observation.md](../development/observation.md) に反映した。

## 方法

- [`probes/m15/observe.m`](probes/m15/observe.m)
  - 準備
    - fixture を `--scenario kinds` で起動する。
    - 通知コード 700〜1799 に `SLSRegisterConnectionNotifyProc` を登録する。
  - 記録
    - fixture のウィンドウに関する通知だけを、payload 付きで記録する。payload のどこかに wid を含むものが対象。
    - 1325 を受けた瞬間には、そのウィンドウの状態も読む。
    - fixture の各手順の 350ms 後に、ウィンドウごとの snapshot を取る。項目は tags、attributes、level、親、bounds、制約、タイトル長、Space、AX の role/subrole。
  - 条件
    - 購読（`SLSRequestNotificationsForWindows`）ありと、なしの 2 通りで実行した。
- [`probes/m15/survey.m`](probes/m15/survey.m)
  - 実際のアプリのウィンドウについて、tags と AX の subrole を読み取り専用で突き合わせた。
- [`probes/m15/titles.m`](probes/m15/titles.m)
  - 画面収録の許可を持たない独立した .app として起動し、fixture のウィンドウのタイトルを読めるかを確かめた（[タイトル](#タイトル)）。
- 2026-11-15 のレビュー後の追加の確認
  - **破棄した ID を含むクエリ**: 自分の接続に作った、表示しないウィンドウを `SLSReleaseWindow` で破棄し、生きているウィンドウと混ぜてクエリした。この確認は `meguri-sys` の単体テストとして残した。
  - **order out したウィンドウの列挙**: `observe.m` の既存の記録で確かめた。
  - **最小化の通知の時刻**: 同じく `observe.m` の既存の記録で確かめた。
- 安全
  - fixture 以外のウィンドウについては、所有者の pid を調べるだけで、内容は出力しない。
  - タイトルは長さだけを記録する。
  - fixture は自分をアクティブにしない。すべての snapshot で、前面アプリは fixture 以外だった。
  - Space の切り替えとネイティブフルスクリーンは、ユーザーの表示を変えるので試していない。

fixture の `kinds` の手順:

1. 標準ウィンドウ A、サイズ固定の F、浮動ユーティリティパネル P、通常のパネル Q を作る。
2. A に子ウィンドウ K を付ける（`addChildWindow`）。
3. A にシート S を出して閉じる。
4. A の level を浮動にしてから通常に戻す。
5. A の alpha を 0 にしてから 1 に戻す。
6. Q を order out し、order in する。
7. F を最小化し、復元する。
8. アプリを隠してから戻す（`unhideWithoutActivation`）。
9. A のタイトルを変える。
10. A のタブとして T を加える。
11. T を選び、A を選び直す。
12. T・K・P・Q を順に閉じて、終了する。

## 結果

### 通知

| コード | 購読 | payload | 届いた場面 |
|---|---|---|---|
| 804 | 要 | `u32` wid | 破棄。`releasedWhenClosed = NO` の close では届かず、プロセス終了時に届いた |
| 806 / 807 | 要 | `u32` wid | 移動・リサイズ。生成時にも届く |
| 808 | 要 | `u32` wid | 重ね順の変化（子ウィンドウやシートの追加、level の変更）。**level を浮動から通常に戻したときに届く通知はこれだけ** |
| 811 | 要 | `u32` wid | 購読済みのウィンドウを持つアプリが、新しいウィンドウを作ったとき。購読前に作られた最初のウィンドウでは届かない。level の変更では届かない |
| 815 | 要 | `u32` wid | 表示された: 生成、復元、unhide、order in、タブを前面へ。重ね順の変化で、状態の変わらない同じアプリのウィンドウにも届く |
| 816 | 要 | `u32` wid | 表示されなくなった: 最小化（アニメーション終了時）、隠す、order out、close、タブを背面へ |
| 1322 | — | — | タイトルを変えても届かなかった（購読の有無によらない） |
| 1325 | 不要 | `u64` Space ID + `u32` wid（12 バイト） | Space にウィンドウが加わった: 新しいウィンドウ（子ウィンドウとシートを含む）、タブを前面へ |
| 1326 | 不要 | 同上 | Space からウィンドウが外れた: 破棄、タブを背面へ、子ウィンドウの close |
| 1327 / 1328 | ? | 12 バイト | 最小化と復元のたびに、アニメーションの開始と終了で 1 回ずつ届いた。fixture の wid は含まない |

- 購読しない場合に届いたのは 1325 と 1326 だけだった。
- 最小化・隠す・order out では、1325 も 1326 も届かない。パネルを close しても 1326 は届かず、Space に残ったままになる。一方、子ウィンドウの close では 1326 が届いた。
- alpha を変えても、どの通知も届かない。
- 811 の意味は、rift の「WindowLevelChanged」とも glide の「kCGSWindowCreated」とも一致しなかった。使わない。
- 1325 を受けた瞬間の bounds は、すでに確定していた。生成直後の `0x0` は、AX 経由で発見していた頃の問題だった。
- 3 回の実行で、通知の種類と回数はすべて同じだった。

### tags と attributes

fixture のウィンドウ（表示中）:

| ウィンドウ | AX | level | 親 | tags（主なもの） | attributes |
|---|---|---|---|---|---|
| A 標準（サイズ可変） | `AXStandardWindow` | 0 | なし | DOCUMENT, KIT_VISIBLE, FULL_SCREEN_CAPABLE, TILE_CAPABLE | 0x3 |
| F サイズ固定 | `AXStandardWindow` | 0 | なし | DOCUMENT, KIT_VISIBLE | 0x3 |
| P 浮動ユーティリティパネル | `AXSystemFloatingWindow` | 3 | なし | FLOATING, PREVENTS_ACTIVATION, IGNORES_CYCLE, FRIEND_OF_FULLSCREEN | 0x3 |
| Q 通常のパネル（サイズ可変） | `AXDialog` | 0 | なし | DOCUMENT, KIT_VISIBLE | 0x3 |
| K 子ウィンドウ | `AXUnknown` | 0 | A | DOCUMENT, ATTACHED, IGNORES_CYCLE | 0x3 |
| S シート（1325 の時点、開くアニメーション中） | `AXWindows` に出ない | 0 | A | FLOATING, ATTACHED, IGNORES_CYCLE | 0x3 |
| S シート（アニメーションの後、表示中） | `AXWindows` に出ない | 0 | なし | DOCUMENT, IGNORES_CYCLE | 0x1 |
| T 背面のタブ | `AXWindows` に出ない | 0 | なし | DOCUMENT, FULL_SCREEN_CAPABLE, TILE_CAPABLE | 0x1。どの Space にも属さない |

- **TILE_CAPABLE**（bit 57）が付くのは、サイズ可変の標準ウィンドウだけだった。サイズ固定のウィンドウ、パネル、浮動ウィンドウには付かない。
- **attributes の bit 1** は、表示中のウィンドウで立つ。最小化・隠す・order out・close・背面のタブで落ちる。
- シートは、開くアニメーションが終わった時点で、表示されたまま親が 0 になり、DOCUMENT と attributes 0x1 に変わった。閉じた後も同じ状態のまま、Space に残った。

状態の変化:

| 操作 | tags | attributes bit 1 |
|---|---|---|
| 最小化 | +MINIATURIZED（アニメーションの開始時点で立つ）、−KIT_VISIBLE | 落ちる（アニメーションの終了時） |
| 復元 | −MINIATURIZED。KIT_VISIBLE は戻らないことがあった | 立つ |
| アプリを隠す | +HIDDEN、−KIT_VISIBLE | 落ちる |
| order out / close | −KIT_VISIBLE | 落ちる |
| level を浮動にする | −DOCUMENT、+FLOATING、+IGNORES_CYCLE、−FULL_SCREEN_CAPABLE、−TILE_CAPABLE（AppKit が付け替える） | 変わらない |
| タブを背面へ | −KIT_VISIBLE | 落ちる（Space からも外れる） |

KIT_VISIBLE は復元後に戻らないことがあるので、表示中かどうかは attributes の bit 1 で判断する。

最小化では、そのウィンドウに届く通知は 816 だけで、届くのはアニメーションが終わったとき（`miniaturize:` から約 268ms 後）だった。アニメーションの開始（約 14ms 後）には 1327 が届くが、payload に fixture の wid は含まれない。そのため、通知を起点に読み直す方式では、最小化を知るのがアニメーションの終わりになる。

AX の subrole は、最小化中のウィンドウと隠したアプリのウィンドウで、`AXStandardWindow` から `AXDialog` に変わった。AX で分類すると、状態によって結果が揺れる。

### 実際のアプリ（読み取りのみ）

[`survey.m`](probes/m15/survey.m) で、現在の Space にある 6 アプリのウィンドウ 7 枚を読んだ。内訳は、Chromium を組み込んだアプリ（Electron・CEF）3、Chromium 系ブラウザ 1、独自に GPU で描画するアプリ 2。

- 標準ウィンドウ 6 枚は、すべて DOCUMENT・KIT_VISIBLE・FULL_SCREEN_CAPABLE・TILE_CAPABLE を持っていた。AX でも `AXStandardWindow` で、サイズは設定可能だった。
- 残り 1 枚は FLOATING・IGNORES_CYCLE のウィンドウだった。非表示でタイトルがなく、AX には出てこない。

### 列挙

`SLSCopyWindowsWithOptionsAndTags(cid, owner, spaces, options, &set, &clear)`:

- **owner:** 0 を渡すと、全接続のウィンドウが返る。
- **options:** 0x2 では表示中のウィンドウだけが返る。0x7 では、最小化中のウィンドウと、隠したアプリのウィンドウも返る。
- **spaces:**
  - NULL を渡すとクラッシュする（SIGSEGV）。
  - 空配列を渡すと、Space の条件がなくなる。この環境では 132 枚が返った（現在の Space だけを渡すと 43 枚）。
- **結果に含まれるもの:**
  - メニューバーなど、WindowServer 自身のウィンドウ（pid 0）も含まれる。
  - order out したウィンドウ、閉じたが生きているパネル、閉じたシートは、options 0x7 では含まれる（0x2 では含まれない）。
  - 背面のタブは、どの Space にも属さないので含まれない。

### まとめ読みの件数

`SLSWindowQueryWindows` の結果の `SLSWindowIteratorGetCount` は、返ったウィンドウの数と常に一致した。

- 存在しない ID は、件数にも結果にも含まれない。生きている ID と混ぜても、順序を変えても、flags が 0 でも 1 でも同じ。
- 直前に `SLSReleaseWindow` で破棄した ID も同じ扱いだった。
- 同じ ID を 2 回渡すと、2 件返る。
- プロセスで最初のクエリだけが遅い。現在の Space の 45 枚で 6.5ms、2 回目からは 0.1〜0.2ms。タイトルの有無によらない。

### AppKit で閉じたウィンドウ

`releasedWhenClosed = NO` の NSWindow は、close して参照を手放しても、WindowServer のウィンドウとしては生き続けた（order out の状態）。close のアニメーションが参照を保持していた。

- 解放されて 804 が届いたのは、次の 2 つをどちらも満たしたときだけだった。
  - `animationBehavior` を None にしてから close する。
  - その後で、AppKit のイベントループにイベントを 1 つ通す。
- 実アプリでも、閉じたウィンドウがしばらく off-screen のまま残ることがありうる。

### サイズ制約

`SLSWindowIteratorGetConstraints` と `SLSPackagesGetWindowConstraints` は、他アプリのウィンドウではサイズ固定の F でも常に `0x0` を返した。サイズ固定かどうかの判定には使えないので、TILE_CAPABLE で代用する。

### タイトル

`SLSWindowQueryWindows` に flags `QUERY_TITLES` を渡すと、fixture のタイトルが取れた。止めた（SIGSTOP）アプリのウィンドウのタイトルも取れた。

**タイトルを取るには、画面収録の許可が必要だった。**

- 許可のない独立した .app（[`titles.m`](probes/m15/titles.m)）からは、`SLSWindowIteratorCopyTitle` が fixture のすべてのウィンドウで NULL を返した。
- CGWindowList の `kCGWindowName` も、同じく返らなかった。
- 許可のあるターミナルから同じバイナリを実行すると、どちらも取れた。
- `CGPreflightScreenCaptureAccess` は、許可のない側で 0、ある側で 1 を返した。この関数は確認のダイアログを出さない。

## MeguriWM への反映

| 情報 | 以前（M1） | M1.5 |
|---|---|---|
| ウィンドウの発見 | `AXWindowCreated`、`AXWindows` | 1325 と、現在の Space の列挙（`SLSCopyWindowsWithOptionsAndTags`） |
| 破棄 | AX の破棄通知、804 | 804。1326 を受けたら読み直し、2 回続けて返らなければ破棄 |
| 最小化 | AX の通知 | tags の MINIATURIZED。815 / 816 を受けて読み直す |
| アプリを隠す | NSWorkspace | NSWorkspace と tags の HIDDEN |
| 表示中か | なし | attributes の bit 1 |
| level の変化 | 806/807 のついでに読む | 808 を受けて読み直す |
| 種別 | AX の role / subrole、サイズが設定可能か | tags・level・親・attributes |
| タイトル | AX | SkyLight（`QUERY_TITLES`）。発見時と、AX がタイトルの変更を知らせたときに読む。画面収録の許可が必要 |
| フォーカス | AX | AX（変わらず） |
| ネイティブフルスクリーン | `AXFullScreen` | tags の FULL_SCREEN（bit 42）。未検証 |

## 未検証

- 別の Space にあるウィンドウでの 1325 / 1326 と、attributes の bit 1 の振る舞い（この Mac は Space が 1 つ）。
- ネイティブフルスクリーンのタグ。
- 1327 / 1328 の意味。最小化と復元のアニメーションで届くが、payload の 12 バイトに fixture の wid は含まれない。
