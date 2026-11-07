"""Write fixtures/vt/compat/*.bin: one small VT stream per behaviour (esctest2-style) plus
vttest-screen-style content. Expected snapshots are blessed separately by the Rust suite."""
import sys, pathlib
out = pathlib.Path(sys.argv[1]); out.mkdir(parents=True, exist_ok=True)
E = "\x1b"; C = E + "["; O = E + "]"; BEL = "\x07"
F = {
 # vttest 1: cursor movement
 "vt1-cursor-box": C+"2J"+C+"1;1H"+"+"+C+"1;20H+"+C+"6;1H+"+C+"6;20H+"+C+"3;5H"+"CUP"+C+"2A"+C+"3C"+"U"+C+"4B"+C+"2D"+"D",
 "vt1-cub-wrap-edge": "abc"+C+"10D"+"X"+C+"1;20H"+C+"5C"+"Y",
 # vttest 2: screen features
 "vt2-decawm-off": C+"?7l"+"0123456789abcdefghijKLMN"+"\r\n"+C+"?7h"+"0123456789abcdefghijKLMN",
 "vt2-decaln": E+"#8",
 "vt2-irm-insert": "abcdef"+C+"1;2H"+C+"4h"+"XY"+C+"4l"+"Z",
 "vt2-lnm-newline": C+"20h"+"ab\ncd"+C+"20l"+"\nef",
 "vt2-reverse-index-top": "one\r\ntwo"+C+"1;1H"+E+"M"+"top",
 "vt2-ind-nel": "a"+E+"D"+"b"+E+"E"+"c",
 # vttest 3: character sets
 "vt3-g1-so-si": E+")0"+"x"+"\x0e"+"lqqk"+"\x0f"+"x",
 "vt3-uk-charset": E+"(A"+"#1"+E+"(B"+"#2",
 "vt3-g0-dec-graphics-box": E+"(0"+"lqk\r\nx x\r\nmqj"+E+"(B",
 # vttest 4: double-size
 "vt4-decdwl": E+"#6"+"wide line"+"\r\n"+E+"#3"+"top half"+"\r\n"+E+"#4"+"top half",
 # vttest 6: terminal reports
 "vt6-da1": C+"c",
 "vt6-da2": C+">c",
 "vt6-cpr": C+"3;7H"+C+"6n",
 "vt6-decxcpr": C+"2;4H"+C+"?6n",
 "vt6-dsr-status": C+"5n",
 # vttest 7: VT52 mode
 "vt7-vt52-mode": C+"?2l"+E+"Y"+chr(32+2)+chr(32+4)+"vt52"+E+"<"+"ansi",
 # vttest 8: insert/delete
 "vt8-ich-dch": "abcdefgh"+C+"1;3H"+C+"2@"+C+"2;1H"+"abcdefgh"+C+"2;3H"+C+"3P",
 "vt8-il-dl-region": "".join(f"{i}\r\n" for i in range(1,6))+"6"+C+"2;5r"+C+"3;1H"+C+"L"+C+"5;1H"+C+"2M"+C+"r",
 # esctest2-style single sequences
 "decstbm-decom": C+"2;4r"+C+"?6h"+C+"1;1H"+"A"+C+"10;1H"+"B"+C+"?6l"+C+"r",
 "decsc-decrc": "ab"+E+"7"+C+"3;5H"+"xy"+E+"8"+"cd",
 "decsc-restores-sgr": C+"31m"+E+"7"+C+"0m"+"x"+E+"8"+"y",
 "rep": "a"+C+"3b"+" "+"-"+C+"5b",
 "ech": "abcdefgh"+C+"1;3H"+C+"3X",
 "decscusr-underline": C+"3 q",
 "decscusr-steady-bar": C+"6 q",
 "xtwinops-size-report": C+"18t"+C+"14t",
 "osc4-query": O+"4;1;?"+BEL,
 "osc10-11-query": O+"10;?"+BEL+O+"11;?"+BEL,
 "decrqm-dec": C+"?2004h"+C+"?2004$p"+C+"?1049$p",
 "decrqm-ansi": C+"4h"+C+"4$p"+C+"20$p",
 "su-sd": "".join(f"L{i}\r\n" for i in range(1,5))+"L5"+C+"2S"+C+"1T",
 "cha-hpa-vpa": C+"5G"+"a"+C+"3d"+"b"+C+"10`"+"c",
 "cht-cbt": "a"+C+"2I"+"b"+C+"Z"+"c",
 "tbc-hts": C+"3g"+C+"1;5H"+E+"H"+C+"1;12H"+E+"H"+"\r\tx\ty",
 "el-ed-variants": "abcdefgh\r\nijklmnop\r\nqrstuvwx"+C+"1;4H"+C+"1K"+C+"2;4H"+C+"0K"+C+"3;4H"+C+"1J",
 "decstr-soft-reset": C+"?6h"+C+"4h"+C+"1m"+C+"!p"+"soft",
 "ris-full-reset": "junk"+O+"2;t"+BEL+E+"c"+"fresh",
 "sgr-partial-resets": C+"1;3;4;9;31;42m"+"A"+C+"22;23m"+"B"+C+"24;29m"+"C"+C+"39;49m"+"D"+C+"0m",
 "sgr-colon-underline": C+"4:3m"+"curly"+C+"4:2m"+"double"+C+"4:0m"+"plain",
 "osc133-prompt-marks": O+"133;A"+BEL+"$ "+O+"133;B"+BEL+"ls"+O+"133;C"+BEL+"\r\nout"+"\r\n"+O+"133;D;0"+BEL,
 "osc9-777-notify": O+"9;build done"+BEL+O+"777;notify;Agent;waiting"+E+"\\",
 "kitty-keyboard-query": C+">1u"+C+"?u"+C+"<u"+C+"?u",
 "xtversion": C+">0q",
}
for name, s in F.items():
    (out / f"{name}.bin").write_bytes(s.encode("utf-8"))
print(len(F))
