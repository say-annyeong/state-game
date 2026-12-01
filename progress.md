주관적 진행도 예상치.

state-game-compiler (0%)
- None

state-game-mod (0%)
- None

state-game-core (5%)
- ModificationSpecifications(30%) (비고: 주석 내용, 기본적인 제공 함수 3개는 변경 계획 없음. 확장 지점은 미정.)

state-game-runtime (75%)
- runtime_engine (0%)
- runtime_task (60%) (비고: 테스트 코드 마이그레이션 필요)
  - scheduler (20%) (비고: 설계가 전부 반영되지 않음, 마이그레이션 필요)
  - runtime_task (80%) (비고: 마이그레이션 필요)
  - verifier (80%) (비고: 마이그레이션 필요)
    - instruction_verifier (???%) (비고: 마이그레이션 필요) 
    - preprocessing (???%) (비고: 마이그레이션 필요) 
    - virtual_machine_instruction_metadata (100%)
  - instruction (95%) (비고: 함수 추가 이외의 다른 변경 사항 없을 예정, 마이그레이션시 기준점 또는 원본)
  - types (100%) (비고: 마이그레이션시 기준점 또는 원본)
- persistent_vector (100%) (비고: API변경 계획 없음)