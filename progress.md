주관적 진행도 예상치.

state-game-compiler (0%)
- None

state-game-mod (0%)
- None

state-game-core (25%)
- ModificationSpecifications(30%)
- State(80%)
- InputSpace(75%)
- InputVariation(95%)

state-game-runtime (80%) (비고: State와 연결은 대체 뭐 어떻게 해야하지?)
- runtime_engine (0%)
- runtime_task (60%) (비고: 테스트 코드 마이그레이션 필요)
  - scheduler (20%) (비고: 설계가 전부 반영되지 않음, 마이그레이션 필요)
  - runtime_task (90%) (비고: 함수 추가 가능성 때문에 완성이라고 보기 어려움. 명령어들이 모인 형태도 임시적으로 결정된 형태이기에 나중에 마이그레이션이 필요할 수 있음.)
  - verifier (90%) (비고: 좀 더 똑똑하게 검증하도록 만드는게 필요할지도)
  - instruction (95%) (비고: 함수 추가 이외의 다른 변경 계획 없음 함수 추가 가능성 때문에 5%부족하다고 작성함. 함수 추가 이외에는 다른 변경할 사항이 없으므로 완성이라고 보아도 됨. 마이그레이션시 기준점 또는 원본)
  - types (100%) (비고: 마이그레이션시 기준점 또는 원본)
- persistent_vector (100%) (비고: API변경 계획 없음)