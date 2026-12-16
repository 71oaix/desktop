# CTM Personal Edition 技术路线与验证

Desktop 基线：v0.3.0，提交 `16e4b0d061b39adb6c7431d1b917e75ef064b225`。上游管理代码为 Rust，前端为 Tauri / React / TypeScript / Mantine；Python 启动器与外部 Core 保持兼容。保留上游历史、LICENSE、NOTICE。上游结构和验证说明见 [架构](../ARCHITECTURE.md) 与 [验证](../VERIFICATION.md)。

M1 沿用已有 workspace 端口与进程管理，先核对配置回读和状态转换，再接入 zrok provider、前端及双语文案。用定向测试覆盖认证和失败行为。M2 调研复用单根 Core 与修改 Core 两条路线；在路径、会话、结果句柄和命令权限的边界得到验证前，不作为生产能力。M3 做全量回归和 Windows 构建。未经隔离验证，不运行会共享正式应用标识或配置的 GUI。

源树内只维护代码和可公开的说明。真实域名、凭证、机器绝对路径以及运行日志不入库。验证记录随实现更新；源码修改、验证通过、Windows 安装包和生产生效分别判断。

多目录的已核实事实与原型边界见[架构调查](workspace-routing.md)。

## Windows 预览包

仅打包、不启动：`npm run tauri build -- --ci --no-sign --config src-tauri/tauri.personal-preview.conf.json -- --locked`。该覆盖配置使用独立应用 ID、程序文件名和每用户 NSIS 安装入口；Desktop 将它对应到独立配置目录，启动与配置恢复都不读取正式工作区。构建时可再合并上游的 uv sidecar 配置；不打包 sidecar 时，测试应选择独立安装的 Core，不指向正式运行实例。

安装、启动和登录共享均须另做隔离验收。本机不运行预览安装程序。不能将正式保留名称用于并行测试；zrok 保留记录的查询与打开分享不是原子操作，连接失败或退出时不会以删除名称、注销账户或接管别的进程作为补偿。
