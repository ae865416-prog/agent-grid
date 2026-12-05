// 一律用 windows 子系統，debug 執行也不要彈出 CMD 黑窗
#![windows_subsystem = "windows"]

fn main() {
    agent_grid_lib::run()
}
