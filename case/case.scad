// fanqie-mp4 外壳参数化骨架（OpenSCAD）
//
// 坐标系（单位 mm）：
//   X = 宽度方向（主板短边），Y = 长度方向（主板长边，+Y 为屏幕上方），
//   Z = 厚度方向（Z=0 为正面外表面，向背面递增）。
// 原点在外壳平面中心。所有 *_x / *_y 均为相对中心的偏移。
//
// 重要：主板厚度、孔位、接口位置均未实测。带 PLACEHOLDER 的参数只是
// 占位默认值，定版打印前必须用卡尺实测后改参数（见 README.md 清单）。
// 本模型是骨架：验证结构与可打印性，不保证与实物贴合。
//
// 用法：
//   openscad -o front.stl -D 'part="front"' case.scad
//   openscad -o back.stl  -D 'part="back"'  case.scad
//   part="assembly" 为预览（带主板/电芯/充放电板示意体，不要拿去打印）
//   part="shells"   为前后壳合体（无示意体）

part = "assembly"; // "front" | "back" | "shells" | "assembly"
explode = 14;      // assembly 预览时前后壳沿 Z 拉开的距离（mm）

/* ---------- 主板（JC3248W535C_I_Y） ---------- */
board_w = 62.0;    // 主板宽【已核实：模块 94.5x62.0，见 docs/hardware.md】
board_l = 94.5;    // 主板长【已核实】
board_t = 10.0;    // 含屏厚度【估算，待卡尺实测】改这个数整机厚度自动跟随

/* ---------- 屏幕开窗 ---------- */
screen_w = 49.0;        // 开窗宽（显示区）
screen_l = 73.4;        // 开窗长（显示区）
screen_r = 2.0;         // 开窗圆角
screen_y_offset = 4.0;  // PLACEHOLDER 开窗中心相对主板中心的 Y 偏移，待实测

/* ---------- 电芯（成品扁聚合物，带 PCM + JST） ---------- */
cell_w = 50.0;  // 约 50（605080 类），待实测所购电芯
cell_l = 80.0;  // 约 80，待实测
cell_t = 6.0;   // 约 6，待实测（鼓包余量靠 stack_gap，不要压紧）

/* ---------- 充放电一体板（与电芯并排、不叠层） ---------- */
// PLACEHOLDER：以下尺寸未定型。默认占位 34x12 是为了塞进电芯下方
// 剩余的条带（内长 95.5 - 电芯 80 后只剩约 15）；实测板子若更长，
// 须改小电芯或加大 extra_l_bottom（见 README「布局余量」）。
charger_w = 34.0;  // PLACEHOLDER 沿 X
charger_l = 12.0;  // PLACEHOLDER 沿 Y
charger_t = 5.0;   // PLACEHOLDER 含 USB-C 座高度

/* ---------- 外壳 ---------- */
wall = 1.8;          // 侧壁厚
front_wall = 1.6;    // 正面边框厚（屏幕在此之后内凹 front_wall）
back_wall = 1.6;     // 背面厚
clearance = 0.5;     // 主板四周单边间隙（FDM 打印误差 + 装配）
corner_r = 4.0;      // 外壳平面圆角
stack_gap = 0.6;     // 主板背面与电芯之间的间隙（可塞薄泡棉，防压电芯）
extra_l_bottom = 0;  // 底部额外加长（给充放电板让位时改大，如 8）
extra_w = 0;         // 宽度额外加宽（一般不用）

/* ---------- 螺丝柱 ---------- */
// 4 颗 M2 自攻螺丝从背面穿入、拧进前壳柱子。柱位在四角、
// X 方向在电芯 footprint 之外，螺丝绝不顶电芯（assert 校验）。
post_r = 3.0;         // 柱半径
post_inset = 2.6;     // 柱中心距内壁
screw_pilot_d = 1.6;  // 前壳柱子导孔（M2 自攻）
screw_clear_d = 2.4;  // 后壳过孔
screw_head_d = 4.2;   // 后壳螺丝头沉孔直径
screw_head_depth = 1.2;

/* ---------- 接口与按键孔（全部 PLACEHOLDER，待实测位置） ---------- */
// 充放电板 USB-C 充电口：默认在底边（-Y 侧壁）、X 居中。
charger_usb_enable = true;
charger_usb_x = 0;        // PLACEHOLDER
charger_usb_w = 10.5;     // 孔宽（USB-C 座约 9 + 间隙）
charger_usb_h = 4.2;      // 孔高
// 主板 USB-C（烧录/传书）：默认在底边、偏右，与充电口错开。
main_usb_enable = true;
main_usb_x = 18;          // PLACEHOLDER
main_usb_w = 10.5;
main_usb_h = 4.2;
main_usb_z = 6.0;         // PLACEHOLDER 孔中心距正面外表面
// TF 卡槽：默认在右侧壁（+X）、偏上。
tf_enable = true;
tf_y = 20;                // PLACEHOLDER
tf_w = 13.0;              // 沿 Y 的槽长
tf_h = 2.2;               // 槽高
tf_z = 6.0;               // PLACEHOLDER 槽中心距正面
// BOOT / RESET / KEY 针孔：默认在背面底部条带、电芯与充放电板 footprint 之外
// （细针戳；若实测按键在电芯下方，针孔方案不成立，须改侧边按键，见 README）。
boot_enable = true;
boot_x = -23; boot_y = -38;   // PLACEHOLDER
reset_enable = true;
reset_x = -19.5; reset_y = -38; // PLACEHOLDER
key_enable = true;
key_x = 23; key_y = -38;      // PLACEHOLDER（KEY 接 IP5306，非开关机）
pinhole_d = 2.0;
// 背面散热槽（充放电板上方）：默认关，怕进灰；需要再开。
vent_enable = false;

/* ---------- 派生尺寸 ---------- */
inner_w = board_w + 2 * clearance + extra_w;
inner_l = board_l + 2 * clearance + extra_l_bottom;
outer_w = inner_w + 2 * wall;
outer_l = inner_l + 2 * wall;
front_depth = front_wall + board_t;
back_depth = stack_gap + cell_t + back_wall;
total_t = front_depth + back_depth;
// 内腔 Y 范围（含底部加长时整体下移，保持主板区居中偏上）
inner_y0 = -inner_l / 2;
inner_y1 = inner_l / 2;
// 电芯与充放电板布局（沿 Y 并排：底部充放电板，上方电芯）
layout_margin = 1.0;
layout_gap = 1.5; // 电芯与充放电板之间的走线间隙
charger_cy = inner_y0 + layout_margin + charger_l / 2;
cell_cy = inner_y0 + layout_margin + charger_l + layout_gap + cell_l / 2;
cell_cx = 0;
charger_cx = 0;
// 螺丝柱位置（四角）
post_x = inner_w / 2 - post_inset;
post_y = inner_l / 2 - post_inset;
posts = [[-post_x, -post_y], [post_x, -post_y],
         [-post_x,  post_y], [post_x,  post_y]];

$fn = 48;
eps = 0.01;

echo(str("outer = ", outer_w, " x ", outer_l, " x ", total_t,
         " mm (front ", front_depth, " + back ", back_depth, ")"));
echo(str("inner = ", inner_w, " x ", inner_l, " mm; cell center y = ",
         cell_cy, ", charger center y = ", charger_cy));

// 布局必须装得下；装不下就报错而不是悄悄重叠。
assert(cell_cy + cell_l / 2 + layout_margin <= inner_y1 + eps,
       "电芯+充放电板沿 Y 装不下：改小 cell_l/charger_l 或加大 extra_l_bottom");
assert(cell_w + 2 * layout_margin <= inner_w,
       "电芯比内腔还宽：改小 cell_w 或加大 extra_w");
assert(charger_w <= inner_w, "充放电板比内腔还宽");
assert(screen_w < board_w && screen_l < board_l, "开窗必须小于主板");
// 螺丝柱（连同半径）必须完全在电芯 footprint 的 X 范围之外。
assert(post_x - post_r > cell_cx + cell_w / 2,
       "螺丝柱侵入电芯 footprint：减小 cell_w 或加大 extra_w");

/* ---------- 基础形体 ---------- */
// 圆角矩形棱柱：中心在原点，Z 从 0 到 h。
module rprism(w, l, h, r) {
    rr = min(r, min(w, l) / 2 - eps);
    hull() for (sx = [-1, 1], sy = [-1, 1])
        translate([sx * (w / 2 - rr), sy * (l / 2 - rr), 0])
            cylinder(r = rr, h = h);
}
// 居中盒子（中心在原点）。
module cbox(w, l, h) cube([w, l, h], center = true);

/* ---------- 前壳：边框 + 主板仓 ---------- */
module front_shell() {
    difference() {
        union() {
            difference() {
                rprism(outer_w, outer_l, front_depth, corner_r);
                // 主板仓（背面开口）
                translate([0, 0, front_wall])
                    rprism(inner_w, inner_l, front_depth - front_wall + 1,
                           max(corner_r - wall, 0.5));
                // 屏幕开窗（贯穿正面边框）
                translate([0, screen_y_offset, -1])
                    rprism(screen_w, screen_l, front_wall + 2, screen_r);
            }
            // 螺丝柱（腔体切完后再加，从正面内壁长到合盖面、与侧壁相连）
            for (p = posts)
                translate([p[0], p[1], front_wall])
                    cylinder(r = post_r, h = front_depth - front_wall);
        }
        // 螺丝导孔
        for (p = posts)
            translate([p[0], p[1], front_wall + 1])
                cylinder(d = screw_pilot_d, h = front_depth);
        // 主板 USB-C（底边侧壁）
        if (main_usb_enable)
            translate([main_usb_x, -outer_l / 2, main_usb_z])
                cbox(main_usb_w, wall + 2, main_usb_h);
        // TF 卡槽（右侧壁）
        if (tf_enable)
            translate([outer_w / 2, tf_y, tf_z])
                cbox(wall + 2, tf_w, tf_h);
    }
}

/* ---------- 后壳：电芯仓 + 充放电板位 ---------- */
// 电芯围栏：四边低栏固定电芯、防滑动挤压；栏高低于电芯厚，
// 合盖时不压电芯。底栏留走线缺口（JST 线去充放电板）。
module cell_fence() {
    rail_t = 1.2;
    rail_h = cell_t - 1.0;
    gap = 0.8; // 围栏与电芯单边间隙（塞泡棉/容差）
    z0 = back_wall;
    // 左右栏（分段，避开四角螺丝柱）
    for (sx = [-1, 1])
        translate([cell_cx + sx * (cell_w / 2 + gap + rail_t / 2),
                   cell_cy, z0 + rail_h / 2])
            cbox(rail_t, cell_l - 16, rail_h);
    // 顶栏
    translate([cell_cx, cell_cy + cell_l / 2 + gap + rail_t / 2,
               z0 + rail_h / 2])
        cbox(cell_w - 12, rail_t, rail_h);
    // 底栏（两段，中间留 14mm 走线缺口）
    for (sx = [-1, 1])
        translate([cell_cx + sx * (7 + (cell_w - 14) / 4),
                   cell_cy - cell_l / 2 - gap - rail_t / 2,
                   z0 + rail_h / 2])
            cbox((cell_w - 14) / 2, rail_t, rail_h);
}

// 充放电板围栏：三边低栏 + USB 口一侧开口。
module charger_fence() {
    rail_t = 1.2;
    rail_h = min(charger_t, cell_t - 1.0);
    gap = 0.6;
    z0 = back_wall;
    for (sx = [-1, 1])
        translate([charger_cx + sx * (charger_w / 2 + gap + rail_t / 2),
                   charger_cy, z0 + rail_h / 2])
            cbox(rail_t, charger_l, rail_h);
    // 顶栏两段，中间留走线缺口（与电芯底栏缺口对齐）
    for (sx = [-1, 1])
        translate([charger_cx + sx * (7 + (charger_w - 14) / 4),
                   charger_cy + charger_l / 2 + gap + rail_t / 2,
                   z0 + rail_h / 2])
            cbox((charger_w - 14) / 2, rail_t, rail_h);
}

module back_shell() {
    difference() {
        union() {
            difference() {
                rprism(outer_w, outer_l, back_depth, corner_r);
                // 内腔（正面开口）：电芯仓 + 充放电板位同腔并排
                translate([0, 0, back_wall])
                    rprism(inner_w, inner_l, back_depth - back_wall + 1,
                           max(corner_r - wall, 0.5));
            }
            // 腔体切完后再加围栏与螺丝柱座，否则会被内腔切掉
            cell_fence();
            charger_fence();
            for (p = posts)
                translate([p[0], p[1], back_wall])
                    cylinder(r = post_r, h = back_depth - back_wall);
        }
        // 螺丝过孔 + 螺丝头沉孔（从背面拧入）
        for (p = posts) {
            translate([p[0], p[1], -1])
                cylinder(d = screw_clear_d, h = back_depth + 2);
            translate([p[0], p[1], -eps])
                cylinder(d = screw_head_d, h = screw_head_depth);
        }
        // 充放电板 USB-C 充电口（底边侧壁，对准充放电板位）
        if (charger_usb_enable)
            translate([charger_usb_x, -outer_l / 2,
                       back_wall + charger_t / 2])
                cbox(charger_usb_w, wall + 2, charger_usb_h);
        // BOOT / RESET / KEY 针孔（背面）
        if (boot_enable)
            translate([boot_x, boot_y, -1])
                cylinder(d = pinhole_d, h = back_wall + 2);
        if (reset_enable)
            translate([reset_x, reset_y, -1])
                cylinder(d = pinhole_d, h = back_wall + 2);
        if (key_enable)
            translate([key_x, key_y, -1])
                cylinder(d = pinhole_d, h = back_wall + 2);
        // 可选散热槽（充放电板上方背面）
        if (vent_enable)
            for (i = [-2 : 2])
                translate([i * 6, charger_cy, back_wall / 2])
                    cbox(3, charger_l - 2, back_wall + 2);
    }
}

/* ---------- 预览示意体（不打印） ---------- */
module ghosts() {
    // 主板（含屏）
    color([0.15, 0.35, 0.2, 0.85])
        translate([0, extra_l_bottom / 2, front_wall + board_t / 2])
            cbox(board_w, board_l, board_t);
    // 显示区
    color([0.55, 0.75, 0.95, 0.9])
        translate([0, screen_y_offset, front_wall / 2])
            cbox(screen_w, screen_l, front_wall);
    // 电芯
    color([0.95, 0.65, 0.25, 0.9])
        translate([cell_cx, cell_cy,
                   front_depth + stack_gap + cell_t / 2])
            cbox(cell_w, cell_l, cell_t);
    // 充放电板
    color([0.6, 0.3, 0.75, 0.9])
        translate([charger_cx, charger_cy,
                   front_depth + stack_gap + charger_t / 2])
            cbox(charger_w, charger_l, charger_t);
}

/* ---------- 输出选择 ---------- */
if (part == "front") {
    front_shell();
} else if (part == "back") {
    back_shell();
} else if (part == "shells") {
    front_shell();
    translate([0, 0, front_depth]) back_shell();
} else { // assembly 预览：沿 Z 爆炸图（前壳 -> 示意体 -> 后壳）
    front_shell();
    ghosts();
    translate([0, 0, front_depth + explode]) back_shell();
}
