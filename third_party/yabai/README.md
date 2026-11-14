# yabai 由来のコード

`native/injector.m` と `native/bootstrap.S` の arm64e スレッド状態変換および Mach thread → pthread → dlopen の手順は、MIT ライセンスの [yabai](https://github.com/koekeishiya/yabai) の `src/osax/loader.m` を参考にしている。元の arm64e 注入実装のクレジットは Jeremy Legendre (`jslegendre`)。

参照したリビジョンは PoC 1 時に fetch 済みの `b2dc8b4c892d74738a6e865d73048ed2dc3c9ed1`。この実装はリポジトリ内の PoC から手順を引き継ぎ、可変長パス、明示的な起動関数、完了確認とメモリ回収を追加した。yabai の scripting addition はロードしない。

著作権表示と MIT ライセンス全文は [LICENSE.txt](LICENSE.txt) に保持する。PoC の出典と記録は [PoC 1 README](../../docs/research/probes/poc1/README.md) を参照。
