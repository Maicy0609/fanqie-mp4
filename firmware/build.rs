// 把 esp-idf-sys 构建时探测到的 cfg（esp_idf_comp_*_enabled、
// esp_idf_version、MCU 名等）转发给本 crate，条件编译才能用。
// 来源：esp-idf-sys BUILD-OPTIONS.md「Conditional compilation」
// https://docs.rs/crate/esp-idf-sys/latest/source/BUILD-OPTIONS.md
fn main() {
    embuild::espidf::sysenv::output();
}
