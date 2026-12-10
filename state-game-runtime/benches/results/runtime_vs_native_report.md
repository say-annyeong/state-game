# 런타임 vs 네이티브 성능 비교 보고서

> 이 결과는 아래 측정일 당시의 벤치마크 정의(78개 항목)를 기록한 이력입니다. 이후 `runtime_vs_native_bench`에 실행 엔진·dispatch·slot·budget 벤치마크를 추가했으며, 새 정의의 측정값은 이 파일에 아직 반영되지 않았습니다.

- 측정일: 2026-12-10 02:12 대한민국 표준시
- 실행: `cargo bench --bench runtime_vs_native_bench -- --noplot` 10회
- 측정 건수: 78개 항목 × 10회 = 780개 Criterion 추정치; 비교 쌍 43개
- Criterion 설정: warm-up 300 ms, 측정 800 ms, 표본 50개를 유지했습니다. 표의 시간은 각 실행에서 Criterion이 산출한 점 추정치 10개의 중앙값입니다. CSV에는 실행별 95% 신뢰구간 추정치와 반복 간 범위도 있습니다.
- 환경: Windows 10.0.19045, rustc 1.98.1 (48a229cea 2026-09-01), CPU 식별자 `Intel64 Family 6 Model 165 Stepping 5, GenuineIntel` (정확한 CPU 모델명은 확인하지 못함).

## 결과 요약

전체 43개 비교 쌍의 런타임/네이티브 시간 배수 중앙값은 **247.27×** (최솟값 1.60×, 최댓값 1751.70×)입니다. 가장 작은 배수는 `instructions/vector_push_1000` / `native_persistent_vector_push`에서 1.60×, 가장 큰 배수는 `workloads/fibonacci_50` / `native`에서 1751.70×였습니다. 비교 배수는 해당 workload의 실행 시간 중앙값 비율이며 통계적 유의성 검정값이 아닙니다.

## 전체 비교 표

단위는 한 번의 Criterion 반복이 처리한 workload 전체의 실행 시간이며 낮을수록 빠릅니다. 네이티브 구현이 여러 개인 경우 각각을 독립 비교로 표시했습니다.

| 시나리오 | 네이티브 구현 | 런타임 구현 | 네이티브 중앙값 | 런타임 중앙값 | 배수 |
|---|---|---|---:|---:|---:|
| `instructions/add_float` | `native` | `runtime_task` | 21.94 ns | 23.160 µs | 1055.73× |
| `instructions/add_integer` | `native` | `runtime_task` | 20.30 ns | 23.430 µs | 1154.30× |
| `instructions/and_boolean` | `native` | `runtime_task` | 35.59 ns | 22.898 µs | 643.41× |
| `instructions/bind_float` | `native` | `runtime_task` | 52.08 ns | 12.878 µs | 247.27× |
| `instructions/bind_integer` | `native` | `runtime_task` | 50.87 ns | 12.908 µs | 253.73× |
| `instructions/bind_string_short` | `native` | `runtime_task` | 7.769 µs | 24.939 µs | 3.21× |
| `instructions/div_float` | `native` | `runtime_task` | 64.95 ns | 23.152 µs | 356.47× |
| `instructions/div_integer` | `native` | `runtime_task` | 208.24 ns | 23.482 µs | 112.77× |
| `instructions/equal_string` | `native` | `runtime_task` | 362.68 ns | 23.151 µs | 63.83× |
| `instructions/less_than_integer` | `native` | `runtime_task` | 22.53 ns | 23.306 µs | 1034.56× |
| `instructions/mul_integer` | `native` | `runtime_task` | 20.91 ns | 22.973 µs | 1098.56× |
| `instructions/pow_float` | `native` | `runtime_task` | 1.845 µs | 26.006 µs | 14.10× |
| `instructions/pow_integer` | `native` | `runtime_task` | 160.30 ns | 23.142 µs | 144.37× |
| `instructions/read_global_memory` | `native_dashmap_try_get` | `runtime_task` | 4.224 µs | 31.156 µs | 7.38× |
| `instructions/rem_euclid_integer` | `native` | `runtime_task` | 590.48 ns | 23.886 µs | 40.45× |
| `instructions/string_combine` | `native` | `runtime_task` | 7.799 µs | 31.276 µs | 4.01× |
| `instructions/string_get_character` | `native` | `runtime_task` | 1.201 µs | 39.807 µs | 33.15× |
| `instructions/string_length_utf8` | `native` | `runtime_task` | 739.77 ns | 24.202 µs | 32.72× |
| `instructions/string_to_integer` | `native` | `runtime_task` | 483.94 ns | 27.041 µs | 55.88× |
| `instructions/sub_integer` | `native` | `runtime_task` | 21.05 ns | 23.262 µs | 1105.27× |
| `instructions/unwrap_some` | `native` | `runtime_task` | 35.08 ns | 18.832 µs | 536.79× |
| `instructions/vector_get_1000` | `native_persistent_vector_get` | `runtime_task` | 751.25 ns | 19.581 µs | 26.07× |
| `instructions/vector_get_1000` | `native_std_vec_get` | `runtime_task` | 44.14 ns | 19.581 µs | 443.65× |
| `instructions/vector_push_1000` | `native_persistent_vector_push` | `runtime_task` | 41.681 µs | 66.637 µs | 1.60× |
| `instructions/vector_push_1000` | `native_std_vec_clone_push` | `runtime_task` | 30.425 µs | 66.637 µs | 2.19× |
| `instructions/write_global_memory` | `native_dashmap_try_entry` | `runtime_task` | 5.163 µs | 33.950 µs | 6.58× |
| `workloads/call_4_args_roundtrip` | `native` | `runtime_task` | 1.60 ns | 2.573 µs | 1610.16× |
| `workloads/counter_loop/param/100` | `native` | `runtime_task` | 137.75 ns | 100.445 µs | 729.21× |
| `workloads/counter_loop/param/100` | `native` | `runtime_task_with_budget` | 137.75 ns | 109.730 µs | 796.62× |
| `workloads/counter_loop/param/1000` | `native` | `runtime_task` | 1.285 µs | 993.365 µs | 772.78× |
| `workloads/counter_loop/param/1000` | `native` | `runtime_task_with_budget` | 1.285 µs | 1.097 ms | 853.71× |
| `workloads/counter_loop/param/10000` | `native` | `runtime_task` | 12.710 µs | 10.113 ms | 795.67× |
| `workloads/counter_loop/param/10000` | `native` | `runtime_task_with_budget` | 12.710 µs | 10.931 ms | 860.07× |
| `workloads/division_by_zero_trap` | `native_result_err` | `runtime_task_trap` | 1.61 ns | 264.29 ns | 164.28× |
| `workloads/fibonacci_50` | `native` | `runtime_task` | 64.12 ns | 112.320 µs | 1751.70× |
| `workloads/global_state_read_modify_write` | `native_dashmap` | `runtime_task` | 8.043 µs | 109.925 µs | 13.67× |
| `workloads/global_state_read_modify_write` | `native_hashmap` | `runtime_task` | 4.914 µs | 109.925 µs | 22.37× |
| `workloads/nested_call_depth_8` | `native` | `runtime_task` | 11.66 ns | 8.217 µs | 704.41× |
| `workloads/string_parse_and_combine` | `native` | `runtime_task` | 8.501 µs | 124.440 µs | 14.64× |
| `workloads/vector_build_and_sum/param/100` | `native_persistent_vector` | `runtime_task` | 45.757 µs | 384.240 µs | 8.40× |
| `workloads/vector_build_and_sum/param/100` | `native_std_vec` | `runtime_task` | 676.16 ns | 384.240 µs | 568.27× |
| `workloads/vector_build_and_sum/param/1000` | `native_persistent_vector` | `runtime_task` | 647.745 µs | 3.961 ms | 6.11× |
| `workloads/vector_build_and_sum/param/1000` | `native_std_vec` | `runtime_task` | 3.004 µs | 3.961 ms | 1318.49× |

## 해석 및 한계

- 런타임 쪽은 `RuntimeTask::run_until_yield` 실행 경로를 포함해 명령 해석·슬롯 처리·작업 실행 비용을 측정합니다. 단일 연산 사례의 네이티브 측정은 대응 연산 중심이므로, 차이를 연산 자체의 비용으로만 해석하면 안 됩니다.
- 복합 workload는 해당 시나리오의 작업 구성과 처리량을 기준으로 비교합니다. 구현 경로와 처리량이 달라질 수 있으므로 결과를 다른 프로그램이나 전체 게임 실행 성능으로 일반화하지 마세요.
- 10회 측정은 순차 수행했으며 시스템 부하·클럭 변화는 별도 통제하지 않았습니다. 반복 간 변동계수는 `runtime_vs_native_summary.csv`에 기록했습니다. Criterion이 직전 실행과 비교해 출력한 변화율은 분석하지 않았습니다.
- `runtime_vs_native_results.csv`: 실행별 추정 시간과 신뢰구간(ns). `runtime_vs_native_summary.csv`: 항목별 10회 중앙값·범위·변동계수. `runtime_vs_native_comparisons.csv`: 네이티브와 런타임 쌍별 비교 및 배수.
