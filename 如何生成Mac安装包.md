# 不用命令：用 GitHub 网页生成 Mac 安装包

同事是 Apple 芯片 Mac，不需要安装 Rust、Node.js，也不需要运行任何命令。

## 你需要准备什么

- 一个 GitHub 账号；
- 下载 `首口值守-GitHub一键构建包.zip`，在 Windows 上解压；
- 不需要安装 Git，不需要命令行，全部在浏览器里点。

## 网页操作步骤

### 1. 新建仓库

1. 登录 GitHub，点右上角 **+ → New repository**。
2. Repository name 填一个英文名，例如 `shoukou-guard-macos`。
3. 选 **Private**（私有）或 Public 都行。
4. **不要勾选** Add a README、Add .gitignore 或 Choose a license，保持空仓库。
5. 点 **Create repository**。

### 2. 上传构建包内容

1. 在新建的空仓库页面，点 **uploading an existing file**。
2. 打开解压后的 `首口值守-GitHub一键构建包` 文件夹，**全选里面的文件和文件夹**，一起拖进网页的上传区域。
3. 稍等文件上传完成。确认上传列表里有这些顶层项：
   - `.github`（里面有 `workflows/build-macos.yml`）
   - `src-tauri`
   - `ui`
   - `package.json`
   - `package-lock.json`
4. 页面底部保留默认提交信息，点绿色 **Commit changes**。

`.github` 文件夹必须上传，否则 GitHub 不会识别自动构建流程。

### 3. 等它自动出安装包

1. 提交完成后，点上方的 **Actions** 标签。
2. 应该能看到工作流 **Build macOS (Apple Silicon)** 已自动开始（黄色圆点，通常 5～10 分钟）。
3. 等它变成绿色勾，点进这次运行。
4. 拉到页面最下面，在 **Artifacts** 中点击 `ShoukouGuard-macOS-arm64-dmg` 下载。
5. 下载的是一个 zip，在 Windows 解压后把里面的 `.dmg` 文件发给同事。

如果 Actions 页面没有自动出现一次运行：点左侧 **Build macOS (Apple Silicon)**，右上角 **Run workflow**，再点绿色 **Run workflow**。说明 `.github` 没上传成功，也可以先检查这项。

## 同事在 Mac 上只要做两步

1. 双击收到的 `.dmg`，把“首口值守”拖进 Applications（应用程序）文件夹。
2. 打开“首口值守”。如果 macOS 提示无法验证开发者（当前构建没有 Apple 开发者签名），到 **系统设置 → 隐私与安全性**，在安全性下方点 **仍要打开**。之后再正常打开即可。

不需要在 Mac 上装开发工具、打开终端或运行脚本。电脑上只需要正常的网络连接。

## 以后怎么更新

这个仓库已经配好：每次向 `main`（或 `master`）分支推送新源码，GitHub 会自动重新构建。

## 如果上传时遇到问题

- **GitHub 提示一次最多传 100 个文件**：这个“一键构建包”只有 30 个左右文件，不会超限。
- **网页上看不到 `.github`**：在 Windows 资源管理器的“查看”里勾选“隐藏的项目”，再从解压目录里直接拖这个文件夹；它的名字只是以点开头，不是系统隐藏目录。
- **Actions 里没有任何工作流**：检查仓库根目录是否存在 `.github/workflows/build-macos.yml`。也可以在 GitHub 网页上点 **Add file → Create new file**，文件名填 `.github/workflows/build-macos.yml`，把源码包里同名文件的内容粘贴进去并提交。
- **私有仓库分钟数用完**：Actions 用私有仓库会消耗额度，公开仓库免费；别人只需能访问仓库，代码本身不含账号或密码。

