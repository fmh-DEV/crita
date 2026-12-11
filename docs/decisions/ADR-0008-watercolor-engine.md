# ADR-0008: Watercolor engine (estudo/backlog — não implementar na fase 1)
- Date: 2026-12-02 | Status: Proposed (deferido; registrar, não iniciar)
- Related: ADR-0023 (posiciona aquarela no eixo de estado; a taxonomia de
  mídias — ribbon/gouache/óleo/impasto — está lá).

## Context

O Crita hoje tem uma **pipeline de pigmento stateless** (ADR-0005:
`color::spectral`, K-M por cor) e o auto-mix por traço (cor do pincel suja com
o canvas). Aquarela é outra categoria: **stateful** — umidade, concentração de
pigmento por célula, transporte, absorção do papel e secagem. Não sai de K-M
sozinho nem de um shader por dab: precisa de um grid de simulação persistente.

Referência open source próxima: **watercolor-playground**
(https://github.com/msurguy/watercolor-playground, MIT, TypeScript + WebGL2).
É a melhor descrição pública do modelo que queremos, e o código é auditável
(não é só uma alegação como a do "Moko"). Como ele funciona:

- **Cor = espectro**. sRGB → curva de refletância de 38 bandas (método do
  spectral.js) → absorbância `A(λ) = −ln R(λ)` → comprimida em **7
  coeficientes** por uma base ajustada offline (Beer–Lambert, glaze
  transparente). Absorbância soma linearmente com a concentração, então a
  simulação só adiciona/move/espalha os 7 números e a mistura continua
  subtrativa. O shader de display reconstrói 16 comprimentos de onda e aplica
  `exp(−A)`. Erro médio ~0.1–0.2 ΔE_OK (×100) vs. o modelo de 38 bandas.
  Os 7 coeficientes + cobertura de branco cabem em 2 texturas RGBA16F.
- **Fluido** adaptado de **inkwash** (https://github.com/johnowhitaker/inkwash,
  MIT) sobre o solver de GPU de **WebGL-Fluid-Simulation** (Pavel Dobryakov):
  velocity/pressure/vorticity (RG16F/R16F, 256 px no lado curto), campo de
  **umidade** em resolução cheia (R16F, seca com o tempo), **pigmento móvel**
  (2× RGBA16F) e **pigmento fixado** no papel (2× RGBA16F), textura de papel
  gerada uma vez.
- **Regra de transporte**: pigmento só se move entre vizinhos onde o papel
  está molhado dos dois lados. Isso conserva pigmento e separa wet-on-dry
  (borda dura) de wet-in-wet (bloom até onde a água alcança). O pigmento é
  puxado para a borda que seca → **tide line** escura.
- **Performance**: só a área molhada simula; só o que mudou é redesenhado;
  simulação para quando seca; undo por tiles de 128 px com orçamento limitado;
  folha máx. 2048×1536.

Créditos que teriam de ser seguidos no port: inkwash (MIT), WebGL-Fluid-Simulation,
water-brush, spectral.js, fontes Hershey/EMS/Relief (SIL OFL / Hershey license),
vpype-js, q-floodfill, heic-to, MediaPipe. Repo MIT; código de terceiros com
suas próprias licenças (ver THIRD_PARTY_NOTICES.md dele).

## Decision

1. **Deferir**. Watercolor engine entra no roadmap como um **novo subsistema**,
   depois da phase 1 (pixel engine + presets + colorsmudge fiel). Não é
   evolução do auto-mix nem do colorsmudge, e não bloqueia nada atual.
2. **Modelo de cor reaproveitado, não reinventado**. O caminho spectral já
   existe (`color::spectral`, ADR-0005). A variante de aquarela precisa da
   forma **comprimida em 7 coeficientes** (absorbância linear) para caber no
   grid e somar com a concentração. Guardar essa base como constante derivada
   do spectral.js, com teste contra o modelo de 38 bandas.
3. **Simulação é dona de si**. Grid de umidade + pigmento móvel + pigmento
   fixo, com transporte condicionado à umidade. Provavelmente **engine
   separada** e/ou subsistema de compositor — não um shader dentro do
   `PaintOp`. Coerente com golden rules 1–2 (core sem wgpu; wgpu no
   compositor).
4. **Spike isolado antes de produção**: implementação de pesquisa fora do
   core (ex.: `apps/`/crate experimental), com **oráculo CPU** para comparar
   frame a frame — mesmo padrão do compositor (ADR-0001) — e latência medida
   (golden rule 3). Só vira engine de produção se o spike passar em
   fidelidade e desempenho.
5. **Separar claramente stateless × stateful**: mistura de pigmento (K-M) é
   função pura e fica no core hoje; aquarela (transporte/secagem) é estado
   por documento e mora na engine de simulação. Ninguém deve depender do
   outro por dentro.
6. **Não fixar arquitetura de GPU cedo**. WebGL2 → wgpu é tradução de shaders
   (WGSL) e descritores de textura; o que importa no port é o *modelo*
   (campos, regra de transporte, formato de dados), não a API. Ver ADR-0002
   sobre backend (core na CPU; GPU só onde fizer sentido, testado contra CPU).

## Consequences

- (+) Fica documentado e rastreável, com referência de código real e licenças
  conhecidas; evita "achismo" sobre como aquarela funciona.
- (+) O trabalho de cor (spectral) já feito é aproveitável; só falta a forma
  comprimida (7 coeficientes) e o display shader.
- (−) Custo alto: simulação de fluidos em GPU, oráculo CPU, undo por tile,
  papéis, brushes específicos de aquarela. Justifica ficar para depois.
- (−) Se algum dia entrar no core, precisa de crate próprio (nada de wgpu no
  core atual) e provavelmente um ADR de aceitação substituindo este.
- Nota: o "Moko" citado como alvo não tem código público verificável; o
  watercolor-playground é a referência concreta que usamos.

## Referências

- watercolor-playground: https://github.com/msurguy/watercolor-playground (MIT;
  demo: https://msurguy.github.io/watercolor-playground/)
- inkwash (modelo de papel molhado): https://github.com/johnowhitaker/inkwash (MIT)
- WebGL-Fluid-Simulation: https://github.com/PavelDoGreat/WebGL-Fluid-Simulation
- water-brush (origem do app): https://github.com/1000ship/water-brush
- spectral.js (dados de cor): https://github.com/rvanwijnen/spectral.js
- Curtis et al. (1997), "Computer-Generated Watercolor" (base teórica clássica).
