# 安全问题反馈

报告时请标明所用的发布版本或源码提交，并附 `shopify-theme-composer version --json` 中的 Go 版本。源码构建请使用[受支持的 Go 修补版本](https://go.dev/dl/)。排查旧版本问题前先备份主题工程及未完成的本地事务。

请勿在公开 Issue、讨论、提交或测试样例中附上可利用的漏洞细节、真实店铺数据、登录信息或未脱敏的运行记录。

如果仓库的 Security 页面提供 **Report a vulnerability**，请使用 [GitHub 私密报告](https://docs.github.com/en/code-security/security-advisories/guidance-on-reporting-and-writing-information-about-vulnerabilities/privately-reporting-a-security-vulnerability)。如果没有这个入口，可先开一个只询问私密联系方式的 Issue，等维护者提供渠道后再提交详情。

请说明操作系统、操作步骤、预期结果与实际影响。建议使用内置中性主题、虚构域名和最少量的配置复现。涉及开发服务时，请注明 Shopify CLI 版本和预览模式。

无需提供访问令牌、密码、Cookie、私钥、整份环境变量或 `.composer/` 目录。请勿在未经授权的店铺、主题或仓库上复现问题。
