#!/usr/bin/env python3
"""Writes the hand-authored VT fixtures (one per sequence family) into this directory.

The recorded ones (claude-startup.bin, vim-session.bin) come from
`WB_TERM_RECORD` via `cargo run -p wb-term --example record` and are not generated here.
Sizes live in crates/wb-term/tests/fixtures.rs; after changing a fixture, re-bless with
`WB_TERM_BLESS=1 cargo test -p wb-term --test fixtures` and review the .grid.txt diff.

    python3 fixtures/vt/generate.py
"""
import os

E = "\x1b"
CSI = E + "["
OSC = E + "]"
ST = E + "\\"
BEL = "\x07"

F = {}

# Colours and attributes.
F["sgr-16"] = "".join(f"{CSI}3{i}m fg{i} {CSI}0m" for i in range(8)) + "\r\n" + \
    "".join(f"{CSI}9{i}m br{i} {CSI}0m" for i in range(8)) + "\r\n" + \
    "".join(f"{CSI}4{i}m bg{i} {CSI}0m" for i in range(8)) + "\r\n" + \
    "".join(f"{CSI}10{i}m bb{i} {CSI}0m" for i in range(8)) + "\r\n" + \
    f"{CSI}1;31mbold red{CSI}0m {CSI}2;32mdim green{CSI}0m {CSI}7;34minverse blue{CSI}0m\r\n"
F["sgr-256"] = "".join(
    f"{CSI}48;5;{i}m{i:>4}" + (f"{CSI}0m\r\n" if i % 16 == 15 else "") for i in range(256)
) + f"{CSI}38;5;196mfg196{CSI}39m {CSI}38:5:46mcolon-form{CSI}m\r\n"
F["sgr-truecolor"] = "".join(
    f"{CSI}48;2;{r};{255 - r};128m " for r in range(0, 256, 4)
) + f"{CSI}0m\r\n{CSI}38;2;250;255;105mbrand yellow{CSI}0m {CSI}38:2::18:52:86mcolon rgb{CSI}0m\r\n"
F["sgr-attrs"] = (
    f"{CSI}1mbold{CSI}22m {CSI}2mdim{CSI}22m {CSI}3mitalic{CSI}23m {CSI}4munder{CSI}24m "
    f"{CSI}4:2mdouble{CSI}24m {CSI}21mdbl21{CSI}24m {CSI}4:3mcurly{CSI}24m {CSI}4:4mdotted{CSI}24m "
    f"{CSI}4:5mdashed{CSI}24m\r\n{CSI}9mstrike{CSI}29m {CSI}8mhidden{CSI}28m {CSI}5mblink{CSI}25m "
    f"{CSI}7minverse{CSI}27m {CSI}1;3;4;9mall{CSI}0m {CSI}58;5;196m{CSI}4mucolor{CSI}0m\r\n"
)

# Screens.
F["alt-screen-1049"] = (
    f"primary 1\r\nprimary 2\r\n$ {CSI}?1049h{CSI}H{CSI}2Jalt screen\r\n  with a TUI{CSI}?1049l"
)
F["alt-screen-1049-active"] = f"shell\r\n{CSI}?1049h{CSI}H{CSI}2J{CSI}7m status {CSI}0m\r\n{CSI}5;3Hinside"
F["alt-screen-47"] = f"keep me{CSI}?47h{CSI}2J{CSI}Hon alt 47{CSI}?47l"
F["alt-screen-1047"] = f"keep 1047\r\n{CSI}?1047h{CSI}Hscratch{CSI}?1047l more"
F["scroll-region"] = (
    f"{CSI}Hheader{CSI}8;1Hfooter{CSI}2;7r{CSI}2;1H"
    + "".join(f"body {i}\r\n" for i in range(12))
    + f"{CSI}r{CSI}7;1Hlast"
)
F["scroll-region-reverse"] = (
    f"{CSI}H" + "".join(f"row{i}\r\n" for i in range(6)) + f"{CSI}2;5r{CSI}2;1H{E}M{E}Minserted{CSI}r"
)
F["insert-delete-line"] = (
    "".join(f"line {i}\r\n" for i in range(6)) + f"{CSI}2;1H{CSI}2L{CSI}2;1Hnew A\r\nnew B"
    f"{CSI}6;1H{CSI}1M"
)
F["insert-delete-char"] = (
    f"abcdefghij\r\n0123456789\r\nERASE-ME-XYZ{CSI}1;3H{CSI}2@{CSI}2;3H{CSI}3P{CSI}3;1H{CSI}5X"
    f"{CSI}4;1H{CSI}4hins{CSI}4lmode{CSI}4;1Habc"
)
F["erase"] = (
    "".join(f"fill {i} xxxxxxxxxxxx\r\n" for i in range(6))
    + f"{CSI}2;5H{CSI}K{CSI}3;5H{CSI}1K{CSI}4;1H{CSI}2K{CSI}5;8H{CSI}J"
)
F["dec-graphics"] = (
    f"{E}(0lqqqqqqqk\r\nx{E}(B box {E}(0x\r\nmqqqwqqqj{E}(B\r\n"
    f"{E})0\x0e`afgjklmnopqrstuvwxyz{{|}}~\x0f ascii again\r\n"
)
F["wide-chars"] = "日本語テキスト|\r\n漢字 and ascii|\r\n😀 emoji 👍🏽|\r\n" + "x" * 39 + "中wrap\r\n"
F["combining"] = "é café ño ǟ Z̵̧\r\n"
F["cursor-movement"] = (
    f"{CSI}3;10HX{CSI}2AU{CSI}5CR{CSI}3BD{CSI}20DL{CSI}1;1HH{E}7{CSI}6;6Hsaved{E}8restored"
    f"{CSI}8GG{CSI}8dd"
)
F["cursor-shapes"] = f"bar{CSI}5 q"
F["cursor-hidden"] = f"no cursor{CSI}?25l"
F["tabs"] = "a\tb\tc\r\n12345678\t|\r\n" + f"{E}H" * 0 + f"{CSI}3g{CSI}1;5H{E}H\r\nx\ty"

# OSC.
F["osc-title"] = f"{OSC}0;first title{BEL}{OSC}2;second title{ST}text{OSC}2;{BEL}"
F["osc7-cwd"] = f"{OSC}7;file://devbox/tmp/my%20project{ST}$ "
F["osc8-hyperlink"] = (
    f"see {OSC}8;;https://clickhouse.com/docs{ST}the docs{OSC}8;;{ST} and "
    f"{OSC}8;id=a;file:///tmp/x.sql{ST}x.sql{OSC}8;;{ST}\r\n"
)
F["osc52-clipboard"] = f"{OSC}52;c;Y29waWVkIHRleHQ={BEL}{OSC}52;c;?{BEL}after"
F["osc-notify"] = f"{OSC}9;Build finished{BEL}{OSC}777;notify;Agent;Waiting for input{ST}{OSC}9;4;1;40{BEL}done"
F["bell"] = f"ding{BEL}"

# Modes.
F["sync-2026"] = f"before{CSI}?2026h{CSI}2J{CSI}Hframe 1\r\nframe body{CSI}?2026l"
F["sync-2026-stalled"] = f"visible{CSI}?2026h\r\nheld back"
F["focus-1004"] = f"{CSI}?1004hfocus on"
F["kitty-keyboard"] = f"{CSI}>1u{CSI}>15u{CSI}<1upopped to 1"
F["mouse-modes"] = f"{CSI}?1002h{CSI}?1006hmouse on"
F["mouse-motion-x10"] = f"{CSI}?1003hany motion, x10"
F["bracketed-paste"] = f"{CSI}?2004h$ "
F["decckm-keypad"] = f"{CSI}?1h{E}=app modes"
F["device-reports"] = f"{CSI}c{CSI}5n{CSI}6n{CSI}>0q{OSC}10;?{BEL}{OSC}11;?{ST}{CSI}?2026$p{CSI}14t{CSI}18t"
F["wrapped-lines"] = (
    "short line\r\n"
    + "".join(chr(ord("a") + i % 26) for i in range(130))
    + "\r\nsecond " + "0123456789" * 9 + "\r\n$ "
)
F["scrollback"] = "".join(f"history line {i:03}\r\n" for i in range(150)) + "$ "
F["shell-prompt"] = (
    f"{OSC}7;file://devbox/work/acme{ST}{OSC}0;acme — zsh{BEL}"
    f"{CSI}1;32muser@devbox{CSI}0m:{CSI}1;34m~/acme{CSI}0m$ ls\r\n"
    f"{CSI}1;34mcrates{CSI}0m  {CSI}1;34mdocs{CSI}0m  Cargo.toml  README.md  {CSI}1;32minstall.sh{CSI}0m\r\n"
    f"{CSI}1;32muser@devbox{CSI}0m:{CSI}1;34m~/acme{CSI}0m$ "
)

here = os.path.dirname(os.path.abspath(__file__))
for name, text in sorted(F.items()):
    with open(os.path.join(here, f"{name}.bin"), "wb") as f:
        f.write(text.encode("utf-8"))
print(f"wrote {len(F)} fixtures")
