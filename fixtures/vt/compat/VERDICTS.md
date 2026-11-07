# VT compat set: verdicts

WB-043's compat fixtures: vttest-screen-style content (`vt1-` … `vt8-`, named after vttest's menu
screens 1–8) and esctest2-style single sequences. Each `.bin` is written by `generate.py`, replays at
20×6 through `tests/support/suite.rs`, and has blessed `.grid.txt` / `.style.json` snapshots from the
`alacritty_terminal` backend. The snapshots are a baseline, not the truth. This table says whether each one
is right.

- **alacritty**: `ok` when the snapshot matches xterm's behaviour (the reference, as in vttest and esctest2),
  `wrong` when it doesn't (the expected result is in the note), `gap` when the grid is right but an event or
  report the app could use is missing.
- **ghostty**: blank until a libghostty-vt backend runs the set (blocked, see WB-043's log). When it does,
  label every fixture whose snapshot differs as `ghostty right`, `alacritty right` or `both wrong`, checked
  against Ghostty.app and xterm.

The vttest screens were not recorded from a vttest binary. None is installed, and running one meant
downloading it. They are hand-written streams that exercise the same features.

| Fixture | alacritty | ghostty | Note |
| --- | --- | --- | --- |
| `cha-hpa-vpa` | ok | | CHA 5, VPA 3, HPA 10 land at col 4, row 2, col 9 |
| `cht-cbt` | ok | | CHT 2 to col 16, CBT back to 16, `c` overwrites `b` |
| `decrqm-ansi` | ok | | IRM set → `4;1$y`, LNM reset → `20;2$y` |
| `decrqm-dec` | ok | | 2004 set → `?2004;1$y`, 1049 reset → `?1049;2$y` |
| `decsc-decrc` | ok | | DECRC returns to col 2 of row 0 |
| `decsc-restores-sgr` | ok | | DECRC restores the saved red foreground |
| `decscusr-steady-bar` | ok | | `CSI 6 SP q` → steady beam |
| `decscusr-underline` | ok | | `CSI 3 SP q` → blinking underline |
| `decstbm-decom` | ok | | Origin mode homes to the region top and clamps CUP to its bottom |
| `decstr-soft-reset` | wrong | | DECSTR resets SGR: `soft` must not be bold |
| `ech` | ok | | ECH 3 blanks `cde` without moving the cursor |
| `el-ed-variants` | ok | | EL 1, EL 0, ED 1 (inclusive of the cursor cell) |
| `kitty-keyboard-query` | ok | | Push 1 → `?1u`; pop → `?0u` |
| `osc10-11-query` | ok | | Replies with the default fg/bg, BEL-terminated like the query |
| `osc133-prompt-marks` | gap | | Grid right; OSC 133 A/B/C/D marks are dropped. libghostty-vt reports them (`OPT_SEMANTIC_PROMPT`), which WB-045 wants |
| `osc4-query` | ok | | Replies with palette entry 1 |
| `osc9-777-notify` | ok | | Both notify forms raise `Notification` (via `backend/osc.rs`, not the emulator) |
| `rep` | ok | | REP repeats the last printed char: `aaaa`, then six dashes |
| `ris-full-reset` | ok | | RIS clears the grid; the title event before it is kept |
| `sgr-colon-underline` | ok | | `4:3` curly, `4:2` double, `4:0` off |
| `sgr-partial-resets` | ok | | 22/23 clear bold+italic, 24/29 underline+strike, 39/49 the colours |
| `su-sd` | ok | | SU 2 moves two lines into history, SD 1 inserts a blank top line |
| `tbc-hts` | ok | | TBC 3 clears all stops; HTS at cols 4 and 11 |
| `vt1-cub-wrap-edge` | ok | | CUB and CUF clamp at the margins and never wrap |
| `vt1-cursor-box` | ok | | Corners, CUU/CUD/CUF/CUB relative moves |
| `vt2-decaln` | ok | | Screen filled with `E`, cursor homed |
| `vt2-decawm-off` | ok | | Without autowrap the last column is overwritten |
| `vt2-ind-nel` | ok | | IND keeps the column; NEL returns to col 0 |
| `vt2-irm-insert` | ok | | Insert mode shifts `bcdef` right; replace mode overwrites |
| `vt2-lnm-newline` | wrong | | With LNM set, LF also returns the carriage: `cd` belongs at col 0 of row 1 and `ef` at col 2 of row 2 |
| `vt2-reverse-index-top` | ok | | RI at the top margin scrolls down |
| `vt3-g0-dec-graphics-box` | ok | | DEC special graphics in G0 draw a box |
| `vt3-g1-so-si` | ok | | SO/SI switch to G1 graphics and back |
| `vt3-uk-charset` | wrong | | `ESC ( A` maps `#` to `£`: expected `£1#2` |
| `vt4-decdwl` | wrong | | DECDWL/DECDHL are not supported: lines draw at normal width. Low impact: agent TUIs don't use them |
| `vt6-cpr` | ok | | CPR reports `3;7R` |
| `vt6-da1` | ok | | `?6c` (VT102). Minimal but valid |
| `vt6-da2` | ok | | `>0;2600;1c` |
| `vt6-decxcpr` | wrong | | No reply to `CSI ? 6 n`. xterm answers `CSI ? 2;4;1 R` |
| `vt6-dsr-status` | ok | | `0n` |
| `vt7-vt52-mode` | wrong | | VT52 mode is not supported: `ESC Y` is swallowed and its row/col bytes print as `"$`. xterm puts `vt52ansi` at row 2, col 4. Low impact |
| `vt8-ich-dch` | ok | | ICH 2 opens two blanks; DCH 3 closes `cde` |
| `vt8-il-dl-region` | ok | | IL/DL act only inside the scroll region |
| `xtversion` | wrong | | No reply to XTVERSION (`CSI > 0 q`); xterm sends a `DCS >\|… ST` name. Some TUIs key features off it |
| `xtwinops-size-report` | ok | | 18t → `8;6;20t`; 14t → `4;0;0t` (no pixel metrics in tests) |

Summary for alacritty: 37 ok, 1 gap, 7 wrong. Of the wrong ones, only `xtversion` and `decxcpr` are likely
to matter to agent TUIs.
