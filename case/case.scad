// fanqie-mp4 外壳参数化骨架（OpenSCAD）
//
// 坐标系（单位 mm）：
//   X = 宽度方向（主板短边），Y = 长度方向（主板长边，+Y 为屏幕上方），
//   Z = 厚度方向（Z=0 为正面外表面，向背面递增）。
// 原点在外壳平面中心。所有 *_x / *_y 均为相对中心的偏移。
//
// 当前口径：ST77922 板（ES3C35P 同款）+ 电芯直连板上 1.25 电池座
// （TP4054 板载充电，外部充放电板已取消，见 docs/hardware.md 与
// docs/board-jc4832w535-pins.md）。
// 尺寸来源：Maicy 2026-12-26 提供的厂家尺寸图（正面+背面/侧面），
// 每个参数注释标图上原数。坐标换算：尺寸图横放，图右短边=外壳顶部
// (+Y，MIC/天线端)，图左短边=底部（USB-C/BOOT/RESET 端）；正面图
// 上长边=外壳左侧 (-X)，下长边=右侧 (+X)；背面图为背面视图，
// 其上长边对应外壳右侧（TF/喇叭座），下长边对应左侧（电池座等）。
// 仍带 PLACEHOLDER 的是图上没给的数（座子高度等），到货卡尺复核
// 清单见 README.md。代工前先打一套验证装配。
//
// 用法：
//   openscad -o front.stl -D 'part="front"' case.scad
//   openscad -o back.stl  -D 'part="back"'  case.scad
//   part="assembly" 为预览（带主板/电芯示意体，不要拿去打印）
//   part="shells"   为前后壳合体（无示意体）

part = "assembly"; // "front" | "back" | "shells" | "assembly"
explode = 14;      // assembly 预览时前后壳沿 Z 拉开的距离（mm）

/* ---------- 主板（JC4832W535 类，3.5 寸） ---------- */
board_w = 54.50;   // 图：54.50(PCB)（=54.50 CTP/BL，屏全宽）
board_l = 101.50;  // 图：101.50(PCB)
board_t = 10.00;   // 图侧面：Total 10.00 = CTP1.00+LCD2.20+GULE0.50+PCB1.60+SMD4.70
board_corner_r = 3.50; // 图：R3.50x4 板角
hole_dx = 47.90;   // 图：47.90(HOLE) 孔距（宽向，距底边 3.30 居中）
hole_dy = 94.50;   // 图：94.50(HOLE) 孔距（长向，距右端 3.50 居中）
hole_r = 1.60;     // 图：R1.60x4 安装孔（孔径 3.20）
hole_boss_r = 2.80; // 图：R2.80x4 孔外圈（boss 半径取此）

/* ---------- 屏幕开窗 ---------- */
// 图：LCD_AA 73.44x48.96（距右端 11.40、距底边 2.77，宽向居中）；
// LCD_VA 74.44x49.96（距右端 10.90、距底边 2.27）；CTP/BL 83.00 长
// （距右端 9.25，长向居中）。开窗取 AA 每边外扩 0.25 防裁边像素、
// 仍小于 VA，边框压住 VA 外沿。
aa_w = 48.96; aa_l = 73.44;   // 图 LCD_AA
va_w = 49.96; va_l = 74.44;   // 图 LCD_VA
screen_w = aa_w + 0.5;        // 49.46
screen_l = aa_l + 0.5;        // 73.94
screen_r = 2.0;               // 开窗圆角（设计值，图上无）
screen_y_offset = 2.63;       // AA 中心：图右端起 11.40+73.44/2=48.12，
                              // 距板中心 50.75-48.12=2.63，向顶部 (+)

/* ---------- 电芯（605080，3000mAh，带保护板，PH2.0 红正黑负） ---------- */
cell_w = 50.0;  // 50【实购规格，待卡尺复核含保护板/出线端】
cell_l = 80.0;  // 80【实购规格，待复核】
cell_t = 6.0;   // 6【实购规格，待复核】鼓包余量靠 stack_gap，不要压紧

/* ---------- 充放电一体板（已取消，保留为备选开关） ---------- */
// 供电核验确认板载 TP4054+Q3+LDO 拓扑后外部充放电板取消，
// 默认 charger_enable=false：无底部条带、电芯居中、外壳不加长加宽。
// 若回退外部板方案，置 true 并把 extra_l_bottom/extra_w 改回 6/6
// （电芯 80 + 充放电板 25 + 间隙边距 3.5 = 108.5 内长；加宽保
// 螺丝柱避电芯），外形变为约 64.7x111.7x19.2，见 docs/hardware.md。
charger_enable = false;
charger_w = 42.0;  // 沿 X【实购规格 25x42 横放，备选时用】
charger_l = 25.0;  // 沿 Y【实购规格，备选时用】
charger_t = 5.0;   // PLACEHOLDER 含 USB-C 座/端子高度，备选时待实测
charger_usb_enable = false; // 备选方案充电口（底边居中，位置占位）
charger_usb_x = 0; charger_usb_w = 10.5; charger_usb_h = 4.2;

/* ---------- 外壳 ---------- */
wall = 1.6;          // 侧壁厚（PETG 3 壁线，压厚度/平面）
front_wall = 1.4;    // 正面边框厚（屏幕在此之后内凹 front_wall）
back_wall = 1.4;     // 背面厚
clearance = 0.5;     // 主板四周单边间隙（FDM 打印误差 + 装配）
corner_r = 5.0;      // 外壳平面圆角（板角 R3.50+壁厚，取 5）
stack_gap = 0.4;     // 主板背面(SMD 面)与电芯间隙（薄泡棉，防压电芯）
extra_l_bottom = 0;  // 底部加长（回退外部充放电板方案时改 6，见上）
extra_w = 0;         // 宽度加宽（同上改 6）。默认电芯居中、螺丝柱在
                     // 电芯长度方向之外（Y 向分离，assert 二维校验），
                     // 无需加宽。

/* ---------- 螺丝柱（对位主板安装孔） ---------- */
// 4 颗 M2 螺丝从背面穿后壳柱 -> 主板安装孔（图 R1.60，孔距
// 94.50x47.90）-> 前壳 boss（图 R2.80 孔外圈），一颗螺丝同时
// 固定主板与合盖。柱位即孔位：x=+-47.90/2, y=+-94.50/2。
// 电芯 50x80 居中，柱在电芯长向之外（47.25-2.8=44.45 > 40），
// 螺丝绝不顶电芯（assert 校验）。螺丝长度约 16~17mm（M2），
// 拧前比对，尖端不穿前壳正面。
post_r = hole_boss_r;  // 2.80，图 R2.80x4
screw_pilot_d = 1.6;   // 前壳 boss 导孔（M2 自攻）
screw_clear_d = 2.4;   // 后壳过孔
screw_head_d = 4.2;    // 后壳螺丝头沉孔直径
screw_head_depth = 1.2;
// 前壳 boss 高度：顶到 PCB 正面。屏面起 CTP1.00+LCD2.20+GULE0.50
// =3.70（图侧面），boss 从正面内壁长到该平面托住 PCB（孔区无屏，
// CTP 长 83.00 居中，孔 y=+-47.25 在 CTP 之外）。
boss_h = 1.00 + 2.20 + 0.50; // 3.70，图侧面分层

/* ---------- 接口与按键孔（位置按尺寸图换算，见文件头坐标说明） ---------- */
// 主板 USB-C：图左短边居中（背面图 13.52+13.73=27.25=54.50/2），
// 即外壳底边 x=0。座子在 PCB 背面，孔中心 z 按 PCB 背面平面
// front_wall+3.70+1.60=6.70 再加座高一半约 1.3【PLACEHOLDER 座高】。
main_usb_enable = true;
main_usb_x = 0;           // 图：13.52/13.73/13.70 三段，USB 居中
main_usb_w = 10.5;        // 孔宽（USB-C 座约 9 + 间隙，设计值）
main_usb_h = 4.6;         // 孔高（设计值，容插头外壳）
main_usb_z = 8.0;         // PLACEHOLDER 座高，待卡尺
// TF 卡槽：背面图上长边，座中心距右端 31.22（图），即
// y = 101.50/2-31.22 = +19.53，外壳右侧壁 (+X) 开槽插卡。
tf_enable = true;
tf_y = 19.53;             // 图：31.22（TF 座中心距右端）
tf_w = 13.0;              // 沿 Y 槽长（TF 卡宽 11 + 间隙，设计值）
tf_h = 2.6;               // 槽高（设计值）
tf_z = 7.6;               // PLACEHOLDER 座高，待卡尺
// 喇叭座：背面图上长边，距 TF 座中心 43.17（图），即
// y = 19.53-43.17 = -23.64，外壳右侧壁。座子本身在壳内接线，
// 侧壁开一排声孔（不用喇叭时可贴胶带封）。
speaker_enable = true;
speaker_y = -23.64;       // 图：43.17（喇叭座-TF 座中心距）
speaker_z = 7.6;          // PLACEHOLDER 同 TF 座高量级
// BOOT / RESET：图左短边，背面图 RESET 距上长边 13.52、BOOT 距
// USB 13.70；换算外壳底边 RESET x=-13.73、BOOT x=+13.70。
// 按键在 PCB 背面朝底边，侧壁针孔细针戳（孔径 2.0）。
boot_enable = true;
boot_x = 13.70;           // 图：13.70（USB-BOOT 中心距）
reset_enable = true;
reset_x = -13.73;         // 图：13.52/13.73（RESET 中心偏中心 13.73）
button_z = 8.0;           // PLACEHOLDER 按键高度，待卡尺
pinhole_d = 2.0;
// MIC：正面图右下，距孔中心横 3.94、纵 9.82（图）；孔中心
// (47.90/2, 94.50/2) 换算 MIC 正面位置 x=27.25-(3.30+9.82)=14.13，
// y=47.25-3.94=43.31。正面边框开收音针孔（AA 顶边 y=39.35 之外）。
mic_enable = true;
mic_x = 14.13;            // 图：9.82/3.30（距底边 13.12，中心偏 14.13）
mic_y = 43.31;            // 图：3.94（距孔中心向内）
mic_d = 1.6;
// 电池座（1.25 2P）：背面图下长边，距右端
// 17.76+19.70+22.43=59.89（图三段），即 y=50.75-59.89=-9.14，
// 外壳左侧 (-X)。转接线从电芯左侧出线、沿左条带到电池座，
// 左围栏在此留缺口（见 cell_fence）。
battery_y = -9.14;        // 图：17.76+19.70+22.43（电池座距右端）
// 其余背面座子（壳内，不开孔，仅记录位置供走线避让）：
// 串口座 y=-33.02（再加 23.88）、I2C 座 y=+13.29（17.76+19.70）、
// 扩展座 y=+32.99（17.76），均在外壳左侧条带。
// 背面散热槽（2026-12-26 Maicy 定版：不买导热硅胶垫等额外
// 材料，靠外壳通风把热量带走）。热源：TP4054 线性充电耗散
// 约 0.38W【计算】、商家数据最高 62°C；芯片确切位置图上没
// 标，估算在主板背面靠 USB-C/电池座的底部区域【估算】，
// 故底部条带作进风口、顶部条带作出风口，竖置时形成烟囱
// 对流，空气经电芯两侧条带（单边约 2.75）与电芯-主板间隙
// （stack_gap）流过电芯与主板背面。
// 槽位只开在电芯 footprint 之外的上下条带（|y|>42，电芯
// 半长 40 + 围栏），绝不开在电芯正后方：防异物直刺电芯、
// 不削弱电芯仓防刺穿背面。槽宽 1.6 手指进不去；内侧另有
// 错位挡板（vent_baffle，槽位与外槽错开半个 pitch）形成
// 迷宫风道，细针也不能直戳到主板，且挡灰。槽区避开螺丝
// 柱（x=+-23.95，槽最外 x=+-17.0）。
vent_enable = true;
vent_slot_w = 1.6;    // 外槽宽（沿 X，手指/异物防护）
vent_slot_l = 6.0;    // 外槽长（沿 Y）
vent_pitch = 3.6;     // 槽中心距（槽间筋 2.0，保背面强度）
vent_count = 10;      // 每区槽数，x=-16.2..+16.2
vent_y = 46.4;        // 槽区中心 |y|（条带 42.0 围栏外沿至
                      // 内壁 51.25 之间，槽 y=43.4..49.4）
vent_baffle_t = 0.8;  // 内挡板厚
vent_baffle_z = 2.6;  // 挡板下表面 z（与背面内壁间隙 1.2 风道）
vent_baffle_w = 38.0; // 挡板沿 X 长（覆盖槽区 x=+-17 并留边）
vent_baffle_l = 8.0;  // 挡板沿 Y 宽（y=42.4..50.4，裙边支撑）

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
cell_cy = charger_enable
    ? inner_y0 + layout_margin + charger_l + layout_gap + cell_l / 2
    : 0; // 默认电芯居中（主板背面），上下各留约 11.25 条带
cell_cx = 0;
charger_cx = 0;
// 螺丝柱位置 = 主板安装孔位（图 94.50x47.90）
post_x = hole_dx / 2;   // 23.95
post_y = hole_dy / 2;   // 47.25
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
// 螺丝柱（连同半径）必须与电芯 footprint 二维分离：X 向在电芯
// 之外，或 Y 向在电芯之外（默认电芯居中时靠 Y 向分离）。
assert(post_x - post_r > cell_cx + cell_w / 2 ||
       post_y - post_r > cell_cy + cell_l / 2,
       "螺丝柱侵入电芯 footprint：减小 cell_w 或加大 extra_w/extra_l_bottom");
// 散热槽必须落在电芯 footprint 之外、且不碰螺丝柱（见 vent_*）。
assert(!vent_enable ||
       vent_y - vent_slot_l / 2 > cell_cy + cell_l / 2 + 2.0,
       "散热槽侵入电芯区：加大 vent_y 或缩短 vent_slot_l");
assert(!vent_enable ||
       (vent_count - 1) * vent_pitch / 2 + vent_slot_w / 2 <
           post_x - post_r,
       "散热槽碰螺丝柱：减小 vent_count/vent_pitch");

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
            // 安装孔 boss（腔体切完后再加，顶到 PCB 正面托板，见 boss_h）
            for (p = posts)
                translate([p[0], p[1], front_wall])
                    cylinder(r = post_r, h = boss_h);
        }
        // 螺丝导孔（boss 内，留 0.8 底厚不穿正面）
        for (p = posts)
            translate([p[0], p[1], front_wall + 0.8])
                cylinder(d = screw_pilot_d, h = boss_h);
        // 主板 USB-C（底边侧壁）
        if (main_usb_enable)
            translate([main_usb_x, -outer_l / 2, main_usb_z])
                cbox(main_usb_w, wall + 2, main_usb_h);
        // TF 卡槽（右侧壁，图 31.22 换算 y=+19.53）
        if (tf_enable)
            translate([outer_w / 2, tf_y, tf_z])
                cbox(wall + 2, tf_w, tf_h);
        // 喇叭声孔（右侧壁一排 5 孔，图 43.17 换算 y=-23.64）
        if (speaker_enable)
            for (i = [-2 : 2])
                translate([outer_w / 2, speaker_y + i * 3.2, speaker_z])
                    rotate([0, 90, 0])
                        cylinder(d = 1.8, h = wall + 2, center = true);
        // BOOT / RESET 针孔（底边侧壁，图 13.70/13.73 换算 x）
        if (boot_enable)
            translate([boot_x, -outer_l / 2, button_z])
                rotate([90, 0, 0])
                    cylinder(d = pinhole_d, h = wall + 2, center = true);
        if (reset_enable)
            translate([reset_x, -outer_l / 2, button_z])
                rotate([90, 0, 0])
                    cylinder(d = pinhole_d, h = wall + 2, center = true);
        // MIC 收音孔（正面边框，图 9.82/3.94 换算）
        if (mic_enable)
            translate([mic_x, mic_y, -1])
                cylinder(d = mic_d, h = front_wall + 2);
    }
}

/* ---------- 后壳：电芯仓 + 充放电板位 ---------- */
// 电芯围栏：四边低栏固定电芯、防滑动挤压；栏高低于电芯厚，
// 合盖时不压电芯。底栏留走线缺口（PH2.0 转接线去主板 1.25 电池座，座子位置待实测）。
module cell_fence() {
    rail_t = 1.2;
    rail_h = cell_t - 1.0;
    gap = 0.8; // 围栏与电芯单边间隙（塞泡棉/容差）
    z0 = back_wall;
    // 右栏整段；左栏分两段，在电池座 y=battery_y（图
    // 17.76+19.70+22.43 换算 -9.14）留 16mm 出线缺口，转接线
    // 从电芯左侧出、沿左条带（宽约 2.25）到板上 1.25 电池座。
    translate([cell_cx + (cell_w / 2 + gap + rail_t / 2),
               cell_cy, z0 + rail_h / 2])
        cbox(rail_t, cell_l - 16, rail_h);
    for (seg = [[-32, battery_y - 8], [battery_y + 8, 32]])
        translate([cell_cx - (cell_w / 2 + gap + rail_t / 2),
                   cell_cy + (seg[0] + seg[1]) / 2, z0 + rail_h / 2])
            cbox(rail_t, seg[1] - seg[0], rail_h);
    // 顶栏
    translate([cell_cx, cell_cy + cell_l / 2 + gap + rail_t / 2,
               z0 + rail_h / 2])
        cbox(cell_w - 12, rail_t, rail_h);
    // 底栏（两段，中间留 14mm 缺口，备用走线/取电芯抠手位）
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

// 散热槽外槽切割体：sign=+1 顶部出风区、-1 底部进风区
// （TP4054 估算在底部，见 vent_* 注释）。圆头槽，只切穿
// 背面壁（z=-1..back_wall+1），不切内挡板。
module vent_slots(sign) {
    for (i = [0 : vent_count - 1]) {
        x = (i - (vent_count - 1) / 2) * vent_pitch;
        hull() for (sy = [-1, 1])
            translate([x, sign * vent_y +
                           sy * (vent_slot_l - vent_slot_w) / 2, -1])
                cylinder(d = vent_slot_w, h = back_wall + 1);
    }
}

// 内挡板：与背面内壁之间留 1.2 风道，挡板自身槽位与外槽
// 错开半个 pitch（迷宫，防直戳/挡灰）；两条长边裙边落到
// 背面内壁支撑，挡板桥跨仅约 8mm，FDM 无需支撑。挡板顶
// z=3.4，距主板 SMD 面（后壳局部 z=back_depth=7.8）4.4，
// 不碰板上元件【估算，装配时目视确认】。
module vent_baffle(sign) {
    skirt_t = 1.0;
    difference() {
        union() {
            // 挡板本体
            translate([0, sign * vent_y,
                       vent_baffle_z + vent_baffle_t / 2])
                cbox(vent_baffle_w, vent_baffle_l, vent_baffle_t);
            // 长边裙边（背面内壁 -> 挡板）
            for (sy = [-1, 1])
                translate([0, sign * vent_y +
                               sy * (vent_baffle_l / 2 - skirt_t / 2),
                           (back_wall + vent_baffle_z +
                            vent_baffle_t) / 2])
                    cbox(vent_baffle_w, skirt_t,
                         vent_baffle_z + vent_baffle_t - back_wall);
        }
        // 挡板槽：与外槽错半 pitch，少一根（x=-14.4..+14.4）
        for (i = [0 : vent_count - 2]) {
            x = (i - (vent_count - 2) / 2) * vent_pitch;
            hull() for (sy = [-1, 1])
                translate([x, sign * vent_y +
                               sy * (vent_slot_l - 1.2 -
                                     vent_slot_w) / 2,
                           vent_baffle_z - 1])
                    cylinder(d = vent_slot_w,
                             h = vent_baffle_t + 2);
        }
    }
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
            if (charger_enable) charger_fence();
            if (vent_enable) for (s = [-1, 1]) vent_baffle(s);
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
        // 背面散热槽：底部进风 + 顶部出风（见 vent_* 注释）
        if (vent_enable) for (s = [-1, 1]) vent_slots(s);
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
    // 充放电板（备选方案才显示）
    if (charger_enable)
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
