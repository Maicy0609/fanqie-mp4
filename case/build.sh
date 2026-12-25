#!/usr/bin/env bash
# 生成外壳 STL（+ 可选预览 PNG）。需要 openscad CLI。
# 用法：./build.sh [png]
set -euo pipefail
cd "$(dirname "$0")"

command -v openscad >/dev/null || {
    echo "未找到 openscad，请先安装（Debian/Ubuntu: sudo apt install openscad）" >&2
    exit 1
}
mkdir -p out
for part in front back; do
    echo "== $part"
    openscad -o "out/case-$part.stl" -D "part=\"$part\"" case.scad
done
ls -lh out/

if [ "${1:-}" = "png" ]; then
    # 无显示器环境用 xvfb-run 包一层
    RUN=(openscad)
    command -v xvfb-run >/dev/null && [ -z "${DISPLAY:-}" ] && RUN=(xvfb-run -a openscad)
    "${RUN[@]}" -o out/front-face.png --imgsize=900,1100 \
        --camera=0,0,6,125,0,200,330 --projection=p --colorscheme=Tomorrow \
        -D 'part="front"' case.scad
    "${RUN[@]}" -o out/back-cavity.png --imgsize=1100,900 \
        --camera=0,0,4,55,0,35,260 --projection=p --colorscheme=Tomorrow \
        -D 'part="back"' case.scad
    "${RUN[@]}" -o out/assembly-exploded.png --imgsize=1100,1000 \
        --camera=0,0,18,60,0,35,380 --projection=p --colorscheme=Tomorrow \
        -D 'part="assembly"' -D 'explode=22' case.scad
    ls -lh out/*.png
fi
