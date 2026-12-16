# CTM Personal Edition 的项目意图

在 Desktop v0.3.0 基础上维护适合个人使用的本地 Coding MCP。ChatGPT、Dot、Gemini 可继续使用原 Core；Desktop 负责选择工作区、连接和进程，不重写 Core。

优先交付固定公网地址和可记住的本地端口：手动启动 Desktop 后可由它启动现有的 zrok v2 保留共享，不再另开终端。之后解决不相邻目录：无需挪动项目，客户端可明确选择目标，多个客户端不得因共享的当前目录串项目。

不做开机自启动、系统服务、域名申请、正式发布或当前版本替换。测试不得影响正式 CTM、隧道、配置、凭证或端口。真实部署值留在本机配置，不进入仓库。多目录的架构尚未确定，候选不视为规格承诺。

[规格](../specification/specification.md) · [实现与验证](../implementation/implementation.md)
