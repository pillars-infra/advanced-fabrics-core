# Advanced Fabrics Core

[English](README.md) · **简体中文**

[![Artifact Hub](https://img.shields.io/endpoint?url=https://artifacthub.io/badge/repository/advanced-fabric)](https://artifacthub.io/packages/search?repo=advanced-fabric)

**[官网](https://advfab.org/zh-CN/)** · [文档](https://advfab.org/handbook/) · [Wiki](https://github.com/pillars-infra/advanced-fabrics-core/wiki) · [讨论](https://github.com/pillars-infra/advanced-fabrics-core/discussions) · [版本发布](https://github.com/pillars-infra/advanced-fabrics-core/releases)

AdvFab 是面向 Kubernetes 的、观测优先且与提供方无关的网络证据控制器。
它把 Linux、Cilium、FRR、DNS、Gateway API 以及声明的拓扑事实转换成带版本的观测资源，
并且不会让缺失的证据看起来像是健康的。

当你需要回答以下问题时，可以使用 AdvFab：

- 当前哪些网络路径可达，且数据是新鲜的？
- 某个路由或放置决策有哪些证据支撑？
- 哪些维度是未知、过时、部分或相互矛盾的？
- 一次单独获得授权的网络变更，是否在同一测量范围内带来了改善？

## 安装

公开的默认配置处于关闭状态，不包含私有清单或凭据。

```sh
helm upgrade --install advanced-fabric \
  oci://ghcr.io/advanced-fabrics/charts/advanced-fabric \
  --version 1.0.0-rc.18 \
  --namespace advanced-fabric --create-namespace
```

用审阅过的 values 文件开启观测：

```yaml
advancedFabric:
  enabled: true
  applyEnabled: false
  networkQuality:
    enabled: true
```

一致性采集器并发运行独立的当前路径、备选路径、DNS 和 DoH 采样窗口，然后刷新 Service TLS 计划。
因此一个失败的采样窗口只计入一次时长，而不会让 Service 发布延迟四个窗口之和。
各阶段的采样次数、超时和并发设置保持不变。采集器预留 100m CPU 和 64 MiB 内存，
突发上限为 2 个 CPU 和 256 MiB；请按实际节点容量配置 `advancedFabric.networkQuality.resources`。
部署后检查观测到的周期时长和新鲜的 Service 证据。

节点本地的 Hubble 服务流量采集器在每个 JSON 事件到达时就进行聚合，只保留计数器，不保留完整的流窗口。
已完成的超时窗口保持现有的 flow/HTTP 请求结构。无效、截断、丢失事件或未知事件的流
会保持上一次观测不变，让它按正常的新鲜度期限过期。成功完成但为空的窗口是测得的零；采集不可用则不是零。

`advancedFabric.serviceTrafficWindow.resources` 只配置这个采集器
（默认：请求 100m CPU/128 MiB，上限 2 个 CPU/1 GiB）。这是为 Hubble、jq 和单个事件大小预留的容量预算，
不是测得的通用峰值，也不是路由策略。真实 jq 的回归测试会在不采样、不限制事件数的情况下输入超过 200 MB 的数据，
检查峰值 RSS 不随完整窗口增长；生产验收仍然需要在实际节点上看到新鲜的观测且没有 OOM 重启。
`requests` 计数器只包含观测到的入站 HTTP L7 `REQUEST` 事件，不包括 `RESPONSE` 和 `SAMPLE`。
未知的 HTTP 事件类型会让旧观测自然过期。在 L7 可见性不完整时，它不是业务总 QPS。
两个计数器都不能证明网络路径健康。

```sh
helm upgrade --install advanced-fabric \
  oci://ghcr.io/advanced-fabrics/charts/advanced-fabric \
  --version 1.0.0-rc.18 \
  --namespace advanced-fabric --create-namespace \
  --values my-values.yaml

kubectl get advancedfabrics.networking.advfab.org
kubectl get networkpathassessments.networking.advfab.org
```

对于受支持的外部评估方案，请使用 [`examples/mvp-values.yaml`](examples/mvp-values.yaml)，
并按照[外部 MVP 快速上手](docs/MVP-QUICKSTART.md)操作。随附的校验器会检查运行中的工作负载、
只观测的安全边界、Observation API，以及至少一个真实节点主体是否已发布。

仅仅安装并不授权修改网络。受保护的应用需要提供方声明的能力、显式策略、RBAC 和经过认证的身份。

## 稳定边界

- 本组件负责测量定义、有边界的采集、证据、观测资源，以及经过显式授权的受保护应用。
- Kubernetes、Cilium、FRR、路由器、DNS 提供方和遥测存储保留各自的生命周期和权限。
- 消费方使用 CRD 和声明的 Observation API；不读取内部 ConfigMap，也不依赖 release 名称、命名空间或 UI。
- Headlamp 客户端独立安装和发布。

参见[组件标准](docs/COMPONENT-STANDARD.md)、[依赖关系图](docs/DEPENDENCIES.md)和
[场景矩阵](docs/SCENARIO-MATRIX.md)。

## 文档

- [Core Wiki](https://github.com/pillars-infra/advanced-fabrics-core/wiki)
  （[advfab.org/handbook](https://advfab.org/handbook/)）：概念、运维导航和项目结构。
  页面在 [`wiki/`](wiki/) 中审阅，合并后自动同步。
- [组件契约](docs/component-contract.md)：生产方与消费方的边界
- [测量目录](docs/osi-measurement-catalog.yaml)：符号、单位、范围、窗口和不确定性
- [权衡观测台](docs/tradeoff-observatory.md)：O/S/I 研究模型
- [网络质量标准](docs/network-quality-standard.md)：可达性与 DNS 证据
- [DNS 上线](docs/dns-shadow-rollout.md)：分阶段启用与回滚
- [安全策略](SECURITY.md)和[贡献指南](CONTRIBUTING.md)

跨实现的规范性决策使用 AFEP。仓库组织正在按照[整合计划](docs/REPOSITORY-CONSOLIDATION.md)简化。

## 开发

```sh
python -m unittest discover -s tests -v
python scripts/validate_component_standard.py
helm lint charts/re8ch-advanced-fabric
helm template test charts/re8ch-advanced-fabric >/dev/null
```

行为变更需要测试、DCO 签署、签名提交、检查通过和审阅。参见 [CONTRIBUTING.md](CONTRIBUTING.md)。

## 许可证

Apache-2.0。Advanced Fabrics 不是 CNCF 项目，也不声称获得 CNCF 认可。

## 独立的 API 与制品

[已发布的原生 API、CLI 和 Helm chart](https://github.com/pillars-infra/advanced-fabrics-core/releases/tag/api-v0.1.0-candidate.1) · [OpenAPI JSON](https://github.com/pillars-infra/advanced-fabrics-core/releases/download/api-v0.1.0-candidate.1/openapi.json)

![制品/模式/源码检查](https://github.com/pillars-infra/advanced-fabrics-core/actions/workflows/component-health.yml/badge.svg)

这个 workflow 徽章覆盖限定范围的制品完整性、文档和源码行为检查，不代表已部署 API 的可用性。
确切的来源、日期和覆盖范围请看 [delivery/status/README.md](delivery/status/README.md) 和该次运行的 JSON。
客户的在线 API 配置是可选的，未配置时状态保持未知；Artifact Hub/OCI 可用性是另一项单独检查。
Scalar 文档嵌在运行中 API 的 /docs 路径下，并非托管的公开试用环境。
网络集成使用的是这些由所有者发布的不可变制品。
