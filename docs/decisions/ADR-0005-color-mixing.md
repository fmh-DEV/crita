# ADR-0005: Mistura de cores — Oklab padrão + modo espectral (Kubelka-Munk)
- Date: 2026-11-26 | Status: Accepted (revised 2026-12-31 — implementado como None/Spectral/Pbm, sem Oklab)

> Nota de revisão (2026-12-31): o código atual em `crates/brush-engine/src/color/mod.rs`
> define `ColorMixMode::{None (default), Spectral, Pbm}` — Kubelka-Munk físico de 38 bandas
> (`Spectral`) e K-M analítico + camada corretiva em sRGB (`Pbm`). Oklab não foi adotado como
> default.

## Context

O colorsmudge (ADR-0002, stub WIP) precisa de um modelo de mistura de cor. O
estado da arte:

- **RGB/sRGB gama**: mistura "suja" — azul + amarelo → cinza/neutro, não verde.
  É o que o Krita faz hoje; a MR de mistura Kubelka-Munk no smudge brush foi
  abandonada sem merge.
- **Oklab** (modelo atual do Capy Canvas, default dos brushes de mistura deles):
  interpolação perceptualmente uniforme, barata (3 componentes + matriz), sem a
  faixa suja do sRGB. Mas é modelo de luz, não de pigmento — azul + amarelo
  continua dessaturado.
- **Perceptual do CSP 2.0+**: proprietário (CELSYS não publica), imita mídia
  tradicional. Referência de UX: o seletor Standard vs. Perceptual e o knob de
  comportamento de mídia expostos ao artista.
- **Espectral (Kubelka-Munk)**: mistura de pigmento real — azul + amarelo =
  verde, complementares escurecem. A referência open source é o spectral.js
  (https://github.com/rvanwijnen/spectral.js, MIT, Ronald van Wijnen):
  upsampling RGB → refletância de 38 bandas (380–750 nm) via 7 curvas base
  (W, C, M, Y, R, G, B; método de Scott Allen Burns), mistura no espaço K/S
  (single-constant K-M), retorno via CIE 1931 CMF × D65 → XYZ → sRGB.
  Licença MIT e teoria de 1931 — sem o problema de patente/licença do Mixbox.
  Referência de port: `spectral.py` do plugin Krita ColorPlus
  (https://github.com/seguso/KritaColorPlus, GPL-3.0; o arquivo em si mantém
  o header MIT do spectral.js) traz a tradução Python direta com todas as
  constantes — foi a fonte do port em `brush-engine/src/color/spectral.rs`.
  Precedente de produto: o ColorPlus mistura a **cor de foreground** com a
  cor do canvas (uma vez por traço) e deixa o pixel engine pintar — azul +
  amarelo = verde com bordas nítidas, sem K-M por pixel. Isso separa duas
  features: mistura da cor do pincel (auto-mix/dirty brush, barata, qualquer
  engine) e mistura dentro do traço (colorsmudge, K-M por pixel, cara).

## Decision

1. **Dois modos de mistura** nas engines que misturam tinta (colorsmudge):
   **Oklab** como default (barato, adequado a blending geral em tempo real) e
   **Espectral** como modo "mídia realista" (espelha o Standard vs. Perceptual
   do CSP). A escolha fica no preset, como no Capy Canvas.
2. **Implementação espectral baseada no modelo do spectral.js 3.0**, portada
   para Rust (`brush-engine/src/color/spectral.rs`; tabelas e fórmulas vindas
   do `spectral.py` do ColorPlus). Constantes a portar: as 7 curvas de
   refletância base (38 amostras cada), as CMFs CIE 1931 ponderadas por D65,
   e o par de fórmulas `K/S = (1−R)² / 2R` e inversa
   `R = 1 + K/S − sqrt((K/S)² + 2·K/S)`.
   A concentração NÃO é `t` puro nem `C = f²·T²·L`: o spectral.js 3.0
   reparametriza pela luminância (CIE Y) de cada cor:
   `t1 = L1·(1−t)²`, `t2 = L2·t²`, `t_mix = t2/(t1+t2)` — é o que faz
   azul+amarelo em 50/50 dar verde, e não um azul-esverdeado. O port mantém
   RGB sRGB encodado 0..1 na fronteira e faz o cálculo em f64 (38 bandas).
3. **Divisão CPU × pixel**: o upsampling RGB → K/S de cada cor do pincel roda
   na CPU, memoizado por cor. Por pixel: soma ponderada dos K/S, inversa de
   K-M e conversão de volta a sRGB (f32 é suficiente, ΔE < 1).
4. **Caminho rápido via LUT 3D** (mesma estratégia do Mixbox): uma textura 3D
   32³–64³ mapeia RGB → coeficientes espectrais (K/S por banda), construída uma
   vez na inicialização (~260 mil entradas para 64³, ≈1 MB em f32). A mistura
   acontece DEPOIS das duas lookups, como soma ponderada linear no espaço
   latente — o hardware faz a interpolação trilinear de graça. A LUT elimina o
   upsampling por pixel, não a mistura. Trade-off: LUT assume modelo fixo;
   tinting strength por pigmento exige dimensões extras ou recálculo.
5. **Escopo do modelo espectral**: opera sobre straight color. Alpha, cobertura
   e composição seguem o pipeline normal da engine — K-M não entra no blending
   de camadas nem no cálculo de cobertura.
6. **Modelo por pixel**: cada pixel guarda 1 cor; um stamp mistura no máximo
   tinta(s) do pincel + cor do pixel (2 cores na maioria dos casos, 4 no teto
   com "pincel sujo" de 3 pigmentos). Mais pigmentos: misturar a paleta antes
   (vira 1 cor no pincel) e depois com a tela. Custo por pixel é constante,
   independente da variedade de cores sob o stamp.
7. **Duas camadas de mistura, independentes**:
   - **Cor do pincel (stroke-level)**: auto-mix/dirty brush (modelo do
     ColorPlus) — antes de cada traço/dab, misturar a cor do foreground com
     a cor do canvas via `spectral_mix`. Barato (uma mistura por traço) e
     funciona com QUALQUER engine, inclusive o pixel engine, com bordas
     nítidas. Não é paint op nem substitui o colorsmudge.
   - **Dentro do traço (pixel-level)**: K-M por pixel no colorsmudge
     (single-constant + LUT). Caro; vem depois do port fiel com Oklab.
   As duas usam o mesmo `color::spectral`; a LUT 3D só otimiza o caminho
   por pixel.

## Consequences

- (+) Diferencial real sobre Krita (sem mistura de pigmento) e Capy Canvas
  (só Oklab): até onde sabemos, seria o primeiro app open source com mistura
  de pigmento integrada ao motor de pintura.
- (+) MIT, teoria K-M é ciência de 1931: sem restrições de licença ou patente
  (diferente do Mixbox).
- (+) Não exige engine GPU: MyPaint 2.0 (2020) já entrega spectral pigment
  blending 100% CPU em produção (libmypaint, OpenMP), e a MR K-M abandonada do
  Krita era CPU/XSIMD. LUT por traço, bandas reduzidas e multithread de dabs
  mantêm o modo espectral viável na CPU; offload para compute shader é
  otimização posterior opcional, nunca requisito (ver ADR-0002).
- (−) Custo por mistura ~20–50× um lerp Oklab; mitigado por memoização de
  cores do pincel e pela LUT, mas o modo espectral será sempre mais pesado —
  por isso Oklab continua default.
- (−) As curvas base são calibradas para sRGB. Wide gamut/HDR (e o futuro
  CMYK via lcms2 para export) exigem regenerar as curvas base pelo método do
  Burns para cada espaço.
- (−) Escopo desta fase: o colorsmudge começa com Oklab (port fiel do Krita,
  ADR-0002). O modo espectral é evolução posterior, não bloqueia o port.


## Adendo (2026-12-10): Pigment-Based Mixing (PBM)

Segunda família de pigmento, **adicional** (não substitui o espectral), exposta
como **propriedade do brush**: `PixelBrushParams.color_mix_mode`
(`ColorMixMode::{Spectral, Pbm}`), ao lado de `tip`. O `AutoMix` passou a ler o
modo do brush; o default continua `Spectral` (compatibilidade).

- **Modelo:** PBM (https://github.com/GameGeek-Saikel/pigment-based-mixing,
  MIT). K-M analítico + camada corretiva em **sRGB**, O(1), **sem LUT** nem
  dados espectrais. Port 1:1 do C++ (`cpp/color_mixing.h`) em
  `crates/brush-engine/src/color/pbm.rs` (cálculo interno f64, API f32).
- **Por que não é "blend mode" separável (Add/Mul/Burn):** PBM é uma função de
  mistura de **tinta** com α de concentração (`mix(base, tint, α)`), a mesma
  interface de `mix_colors`. O template de blend mode separável `f(dst,src)`
  não carrega o α de tinta e não reproduz azul+amarelo=verde de forma
  consistente — por isso entra como **Color Mixing Mode**, não blend mode.
- **Licença:** o **código** do PBM é MIT (JS/Python/Java/C++/docs). O **Mixbox**
  (CC BY-NC 4.0) **não está no repo** e não é usado pelo crita — apenas as
  *constantes* do PBM foram calibradas contra a saída do Mixbox pelo autor do
  PBM; não copiamos código do Mixbox. Integração considerada legalmente segura
  pela direção do projeto (ver discussão da tarefa). Ver ADR-0022 (roadmap).
- **Onde aplica:** hoje no **auto-mix** (cor do pincel × canvas), memoizado por
  dab — fora do hot path do dab. Um uso futuro seria composição por-pixel no
  colorsmudge (composite op não separável), em item/ADR próprio.
- **Medição (release, arm64):** PBM ≈ 81 ns/mix (~12.3 M/s) vs espectral
  ≈ 266 ns/mix (~3.8 M/s) → ~3.3× mais rápido, sem tabelas.
- **Paridade:** testes em `pbm.rs` comparam com a implementação oficial (C++/
  Python bit-idênticos) a ΔE ~< 1e-6, além de identidade nos extremos, simetria
  de troca, amarelo+azul=verde e robustez a cores extremas.

## Referências

- spectral.js: https://github.com/rvanwijnen/spectral.js (demo: https://spectraljs.com/)
- Krita ColorPlus (port Python de referência: `pykrita/recent_color/spectral.py`):
  https://github.com/seguso/KritaColorPlus
- Port em Rust do Crita: `crates/brush-engine/src/color/spectral.rs` (testes
  azul+amarelo→verde, concentração por luminância, extremos, cinza).
- CSP Perceptual mixing: https://tips.clip-studio.com/en-us/articles/8216
- Kubelka & Munk (1931): absorção/espalhamento em camadas de pigmento.
- Scott Allen Burns: "Generating Reflectance Curves from sRGB Triplets".
- Mixbox (referência da estratégia LUT): https://scrtwpns.com/mixbox/
- Pigment-Based Mixing (PBM, MIT) — port em Rust: `crates/brush-engine/src/color/pbm.rs`:
  https://github.com/GameGeek-Saikel/pigment-based-mixing
- MyPaint 2.0 (precedente de spectral blending em CPU):
  https://github.com/mypaint/mypaint/blob/master/lib/blending.hpp
