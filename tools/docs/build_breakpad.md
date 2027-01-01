# build_breakpad.boyia 使用说明

在 Windows 上用本机 Visual Studio 2026 构建 Breakpad 的工具链脚本，不依赖 vcpkg。

- 脚本位置：`examples/boyia_cli/script/build_breakpad.boyia`
- 适用平台：仅 Windows
- 固定源码版本：Breakpad tag `v2026.07.24`，commit `69e9aada412e81575a95d0d94f4592fe1b8dfc15`
- 源码优先级：GitCode 镜像优先，GitHub 兜底

## 1. 前置条件

| 依赖 | 要求 |
|---|---|
| Visual Studio 2026 | 需安装「使用 C++ 的桌面开发」x64 工具集；脚本通过 `vswhere` 按 `[18.0,19.0)` 查找到 18.x 实例 |
| DIA SDK | VS 安装时自带，脚本会校验 `DIA SDK/include/dia2.h` 与 `DIA SDK/lib/amd64/diaguids.lib` |
| Git | 需要能在 `PATH` 中执行，用于克隆源码和校验 commit |
| Boyia CLI | `cargo build -p boyia_cli` 生成，脚本用到动态插件 `PathPlugin.join` |

脚本自身不下载 CMake，直接使用 VS 自带的 `Common7/IDE/CommonExtensions/Microsoft/CMake/CMake/bin/cmake.exe` 和 `MSBuild/Current/Bin/MSBuild.exe`。

## 2. 运行方式

在 `examples/boyia_cli` 目录下执行（产物路径基于当前工作目录）：

```powershell
cd examples\boyia_cli
$env:BOYIA_ENABLE_DYLIB_BUILTINS = '1'
..\..\target\debug\boyia_cli.exe script\build_breakpad.boyia
```

带参数时，参数写在脚本路径之后：

```powershell
..\..\target\debug\boyia_cli.exe script\build_breakpad.boyia --crt=static
```

参数以 `--name=value` 形式传给脚本，脚本通过 `OS.arg("name")` 读取；未识别的取值会直接报错退出。

> **注意**：`-h` / `--help` 被 Boyia CLI 自身占用，会打印 CLI 用法而不是脚本用法。

## 3. 支持的命令行参数

| 参数 | 取值 | 默认 | 说明 |
|---|---|---|---|
| `--crt` | `dynamic` / `static` | `dynamic` | 选择 MSVC 运行库：`dynamic` 映射 `MultiThreadedDLL`，`static` 映射 `MultiThreaded` |

`--crt=static` 生成的 exe 不再依赖 `MSVCP140.dll` / `VCRUNTIME140*.dll`，便于免安装 VC 运行库分发，体积会变大。

实测对比（Release x64）：

| 产物 | `--crt=dynamic` | `--crt=static` |
|---|---|---|
| `dump_syms.exe` | 94,208 字节 | 249,344 字节 |
| `minidump_stackwalk.exe` | 844,288 字节 | 1,174,528 字节 |
| `minidump_dump.exe` | 290,816 字节 | 586,752 字节 |
| 运行库依赖 | `MSVCP140.dll`、`VCRUNTIME140*.dll`、`api-ms-win-crt-*.dll` | 无（仅系统 DLL） |

## 4. 执行流程

脚本按以下顺序执行，任一阶段失败会打印日志路径并停止：

1. `git-version` —— 确认 Git 可用。
2. `find-vs2026` —— 用 `vswhere` 定位 VS2026，并检查 CMake、MSBuild、DIA SDK。
3. `check-breakpad-gitcode` / `check-breakpad-github` —— 探测可用的源码仓库。
4. `clone-breakpad` —— 若 `third_party_build/breakpad` 不存在则浅克隆。
5. `check-breakpad-commit` —— 校验 HEAD 是否为固定 commit，不一致则 `fetch` + `checkout` 到该 commit。
6. 生成 VS 工程文件（CMakeLists.txt、unistd.h、getopt.c、path_helper.cc）。
7. `configure-vs2026` —— 以 `Visual Studio 18 2026` 生成器、x64 架构配置工程。
8. `build-vs2026-release` —— 用 MSBuild 构建 `INSTALL` 目标，工具集 `v145`，配置 `Release|x64`。

## 5. 目录与产物

所有生成物位于 `examples/boyia_cli/third_party_build/`：

```text
third_party_build/
├── breakpad/                  # Breakpad 源码（固定 commit）
├── breakpad-vs2026/           # 脚本生成的 VS 工程与兼容源码
├── breakpad-vs2026-build/     # CMake/MSBuild 中间产物
├── breakpad-install/          # 最终产物
│   ├── bin/
│   │   ├── dump_syms.exe
│   │   ├── minidump_stackwalk.exe
│   │   └── minidump_dump.exe
│   ├── lib/
│   │   ├── libbreakpad.lib
│   │   └── libbreakpad_client.lib
│   └── include/               # Breakpad 客户端头文件
└── logs/                      # 每个阶段的 stdout/stderr 日志
```

该目录已由 `examples/boyia_cli/.gitignore` 忽略。

## 6. 生成与使用符号文件

`dump_syms.exe` 将符号输出到 stdout，不自动写文件。按 Breakpad 标准布局保存，`minidump_stackwalk` 可直接使用：

```powershell
$bin = 'examples\boyia_cli\third_party_build\breakpad-install\bin'
& "$bin\dump_syms.exe" 'target\debug\boyia_cli.exe' > boyia_cli.sym
```

符号文件头会给出模块 ID：

```text
MODULE windows x86_64 <GUID><Age> boyia_cli.pdb
```

按该 ID 建立目录后即可用于堆栈还原：

```text
symbols/windows/boyia_cli.pdb/<GUID><Age>/boyia_cli.sym
```

## 7. 常见问题

**找不到 Visual Studio 2026**
确认已安装 18.x 版本与 x64 C++ 工具集；`vswhere -all` 中应存在 `displayName` 为 `Visual Studio Community 2026` 且 `installationVersion` 为 `18.x` 的实例。

**DIA SDK 校验失败**
VS 必须包含 DIA SDK 组件，检查 `<VS 安装目录>\DIA SDK\include\dia2.h` 和 `DIA SDK\lib\amd64\diaguids.lib` 是否存在。

**源码 commit 不匹配**
脚本会自动 `fetch` 固定 tag 并 `checkout` 到固定 commit；若网络不可用，可手动把仓库放到 `third_party_build/breakpad` 并保证 HEAD 指向该 commit。

**CMake 缓存导致配置失败**
切换过工具链时删除 `third_party_build/breakpad-vs2026-build` 后重试。

**编译错误查看**
每个阶段的完整输出保存在 `third_party_build/logs/<阶段名>.log`。

**Windows CRT 依赖缺失**
线上机器缺少 VC 运行库时，用 `--crt=static` 重新构建，产物不再依赖 `MSVCP140.dll`。

## 8. 维护提示

- 升级 Breakpad 版本：同步修改脚本中的 `breakpadTag` 与 `breakpadCommit`，两者必须匹配同一提交。
- 升级编译器：修改 `vswhere` 版本区间、CMake 生成器名称、`PlatformToolset` 三处需一起调整（VS2026 对应 `[18.0,19.0)`、`Visual Studio 18 2026`、`v145`）。
- 新版本 Breakpad 若已修复 MSVC 兼容问题，脚本不再需要额外补丁；当前版本已移除补丁步骤。
