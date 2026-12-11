//! 构建脚本：在 Windows 目标上将 icon.ico 嵌入可执行文件资源，确保任务栏与资源管理器图标清晰。
fn main() {
    println!("cargo:rerun-if-changed=../../assets/icon.ico");
    println!("cargo:rerun-if-changed=../../assets/icon.png");

    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/icon.ico");
        res.set("ProductName", "JoveDM");
        res.set("FileDescription", "JoveDM 本地代理助手");
        let _ = res.compile();
    }
}
