# 安全和隐私 / Security and privacy

不要公开密钥、登录页面、付款信息、完整的浏览记录或含隐私的截图。发现漏洞时，请通过 GitHub 提供的私密报告入口联系维护者（如可用）。没有私密入口时，请只发布请求私下联系的简短说明。不要在公开 issue 里放漏洞细节。

The app uses Windows DPAPI for the saved API key. The service URL, model name, glossary and keyboard preferences are stored as ordinary per-user settings. A custom endpoint can see submitted text and matching glossary terms. Only connect trusted services and install trusted model files. Stop translation before opening sensitive pages. If you expose an API key, revoke it at the provider.

For a security issue, use private vulnerability reporting if available. Otherwise ask for a private contact in a public issue without sensitive details.
