/// 宿主机、账号服务和更新的提示用哪种语言；由 App 的语言设置决定。
#[flutter_rust_bridge::frb(sync)]
pub fn set_ui_language(zh: bool) {
    rd_update::set_english(!zh);
}

pub(crate) fn zh() -> bool {
    !rd_update::english()
}

#[flutter_rust_bridge::frb(init)]
pub fn init_app() {
    // Default utilities - feel free to customize
    flutter_rust_bridge::setup_default_user_utils();
}
