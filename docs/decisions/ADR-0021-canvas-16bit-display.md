# ADR-0021: Apresentação do canvas em 16 bits (RGBA16F) vs. 8 bits + dither

- Date: 2026-12-09 (rev. 2026-12-31) | Status: Accepted (partially implemented — compositor GPU em Rgba16Float) | Related: ADR-0009, ADR-0016, ADR-0018, ADR-0020

> Nota de revisão (2026-12-31): o compositor tiled em `crates/render-wgpu/src/lib.rs` já usa
> `wgpu::TextureFormat::Rgba16Float` (8 B/texel) para tiles de camada e cadeia offscreen.
> O dither determinístico no motor de pintura continua ativo no `PixelBrush`
> (`crates/brush-engine/src/paintops/pixel/op.rs`).

> Nota de numeração: o pedido citou “ADR-0018”, mas esse número já está em uso
> (craft-first architecture). Este documento é o **ADR-0021**. O assunto é a
> **profundidade da textura de exibição** do canvas; complementa o ADR-0016
> (redução/detalhe do display) e o ADR-0018 (usar o canvas do craft).

## Resumo executivo

O sintoma que motivou a discussão — “degraus/faixas na transição de cor de
_color dynamics_ (Mix/Darken) em pincéis grandes, visível no zoom e às vezes sem
zoom” — foi investigado com medição e tem **duas causas distintas**:

1. **Banding de 8 bits** na rampa lenta de cor (cor muda < 1 nível de 8 bits por
   pixel). Mitigado hoje por **dither determinístico** no motor (ADR do dither).
2. **Ripple geométrico de borda** por **tamanho dinâmico** (`Size` ligado à
   pressão, que é o default): o contorno é a união de discos de raios diferentes
   (medido: ripple 0.14–0.19 na borda, 0.00 no interior). **Não** é acúmulo de
   alpha; o modelo “wash/max-cobertura” **piora** (0.26). O remédio do Krita é
   *stroke anti-aliasing* + amostragem densa, não profundidade de textura.

Ou seja: **16 bits resolveria (1) de forma “de fábrica”, mas não (2)**. Este ADR
avalia migrar a apresentação para 16 bits e conclui que **não vale a pena agora**
(ver tabela e critérios na §4).

---

## 1. Diagnóstico do pipeline atual

### 1.1 Caminho exato dos dados hoje

```
PixelBrush (crita-brush-engine)                         [engine, sem UI]
  buffer interno  Image f32 linha-reta (straight alpha), 2048x1280 físico @2x
        │  (pintura por dab; zero alocação por dab; dirty rect por dab)
        ▼
CanvasSource: craft::ui::canvas::RasterSource          [adapter, ui-egui/src/canvas.rs]
  read(region, factor, out: &mut egui::ColorImage)
     - reduce_by_factor(region, factor) / prefilter (minificação)
     - dither determinístico (cor) quando color dynamics ativa
     - over_white → Color32 (sRGBA u8 **premultiplicado**)
        ▼
craft RasterDisplay (crates/ui-canvas/src/canvas/raster/mod.rs)
  - texture_factor(bounds, side)  → base reduzida (potência de 2)
  - DetailPlan::in_view(view,…)   → textura de detalhe 1 texel/px ao ampliar
  - TextureStore::put / put_region(Context, key, Revision, ColorImage)
        ▼
egui / epaint  (TextureHandle)                          [epaint]
  - upload parcial de dirty rects (delta por Revision)
  - textura epaint: **wgpu::TextureFormat::Rgba8Unorm** (fixo no epaint)
        ▼
egui-wgpu renderer  →  superfície  Rgba8UnormSrgb/Bgra8Unorm
```

### 1.2 O que já existe (reaproveitável) e onde está o acoplamento

| Peça | Estado | Acoplamento com 8 bits |
|---|---|---|
| `RasterSource::read(region, factor, &mut egui::ColorImage)` | craft | **Fixo**: `ColorImage` = sRGBA u8 pre-mult |
| `TextureStore::put/put_region(... ColorImage)` | craft (`ui-contract`) | **Fixo**: só `ColorImage` |
| `DetailPlan` / `texture_factor` (mip/LOD) | craft | Independente de formato (bom) |
| Desenho do quad/mesh (`Shape::mesh`, `TextureId`) | craft + egui | Textura gerida pelo epaint (Rgba8Unorm) |
| Renderer wgpu (`egui-wgpu 0.37`) | eframe/egui | `epaint` **assume `Rgba8Unorm`** para texturas de usuário |
| `Image` interno `f32` | crita-brush-engine | **Já é alta precisão** (o gargalo não é aqui) |

**Conclusão da §1:** o motor **já trabalha em f32**. O 8 bits aparece **só na
fronteira de exibição** (`ColorImage`/epaint). O acoplamento real é o par
`RasterSource::read → ColorImage` e `epaint::TextureHandle = Rgba8Unorm`.

---

## 2. Impacto de memória, banda e latência em 3868×2016

Área = 3868 × 2016 = **7.797.888 px**.

| Métrica | 8 bits (RGBA8, 4 B/px) | 16 bits (RGBA16F, 8 B/px) | Fator |
|---|---|---|---|
| Buffer de tela (1 nível) | 31,2 MB | **62,4 MB** | 2× |
| Buffer CPU f32 do motor (RGBA f32, 16 B/px) | 124,8 MB | 124,8 MB | — (igual) |
| Upload cheio (1º frame) | 31,2 MB | 62,4 MB | 2× |
| Upload por dirty rect (traço) ≈ área do dab × nº dabs | proporcional | **2×** | 2× |
| Base reduzida (fator k, p/ side ≤ 8192) | ~1/k² | ~1/k² ×2 | 2× |
| `DetailPlan` (região visível 1:1) | ~tela | **2×** | 2× |

Custo por dab no **hot path** de pintura: **não muda** — a engine pinta em f32
no `Image` interno, sem tocar GPU/`ColorImage`. O 2× é só no **upload** das
dirty rects (CPU→GPU) e no consumo de VRAM da textura de exibição.

### 2.1 Latência / framerate em traços rápidos (brush > 50 px)

- Um dab de 100 px toca ~π·50² ≈ 7.854 px. O upload atual é por dirty rect
  (deltas), tipicamente alguns milhares de px por frame → **~tens de KB**. Com
  16 bits, **~2× esses KB**. Em 60 fps isso continua **abaixo de ~1 MB/frame**:
  banda não é o gargalo nesse cenário.
- O gargalo real de traços rápidos é **CPU de rasterização por dab** (máscara +
  composição), **não** o upload. 16 bits **não** melhora nem piora isso.
- Onde 16 bits **pesaria**: **memória/VRAM** da textura de tela (2× = +31 MB) e
  o **upload do primeiro frame / re-fit / zoom** (recria textura → 62 MB num
  pico). Em máquinas com GPU integrada / pouca VRAM, é um risco marginal.

**Conclusão da §2:** o impacto é **memória/banda 2× na exibição**, **não no hot
path**. Para 3868×2016 é aceitável em desktop, mas é custo permanente por um
ganho que só evita banding (que o dither já disfarça).

---

## 3. O que quebraria e pontos de risco

### 3.1 Fronteira craft / egui (o bloqueio principal)

- **`epaint` fixa `Rgba8Unorm` para texturas de usuário.** Não há API pública do
  `egui 0.37`/`egui-wgpu 0.37` para registrar uma textura `Rgba16Float` e
  desenhá-la como um `Shape` normal. Para usar 16 bits seria preciso:
  - renderizar o canvas num **`wgpu::Texture` `Rgba16Float` próprio** e integrá-lo
    ao egui por **`egui_wgpu::CallbackTrait` (render callback)** com um quad e
    shader próprios; **ou**
  - substituir o `RasterDisplay` do craft por um widget de canvas 16 bits
    próprio — **viola o ADR-0018** (não inventar canvas quando o craft tem um).
- **`DetailPlan`/`texture_factor`** são reutilizáveis (não dependem de formato),
  mas hoje escrevem por `TextureStore::put_region(... ColorImage)`; precisariam
  de uma variante de upload 16 bits (mexer no **`ui-contract`** da craft).
- **Cor / gerenciamento de cor:** sRGB vs. linear. O epaint assume sRGB no
  display; um callback wgpu teria de **replicar o mapeamento sRGB/linear** e o
  over-white do adapter (hoje `ColorImage` já sai premultiplicado sRGB).

### 3.2 Separação engine / UI

- A engine (`crita_brush_engine`) **já está desacoplada**: opera em `Image f32`
  e não conhece GPU/janela. O 16 bits é **decisão da camada de exibição**
  (`ui-egui` + craft). **Nada vazaria para a engine.**
- O risco é o inverso: um callback wgpu vive no `ui-egui`/eframe, acoplando o
  **adapter de exibição** ao `wgpu` (hoje ele é agnóstico, só `ColorImage`).
  Haveria um caminho de render “especial” coexistindo com o egui.

### 3.3 Compatibilidade e regressões

- **Zoom/minificação:** precisa funcionar com `DetailPlan` no novo caminho; hoje
  validado para 8 bits. Reimplementar filtro/mip no callback = risco de
  regressão visual.
- **Conta-gotas / exportação / dump:** o dump (PPM/PNG) e o color picker leem o
  `Image` interno (f32) — **indiferentes** ao formato de tela. Baixo risco.
- **Manutenção vs. upstream craft/PhotoCraft:** caminho de render paralelo fica
  **fora do upstream**; cada atualização da craft pode conflitar. Alto custo de
  manutenção a longo prazo.

---

## 4. Alternativas, esforço e recomendação

### Cenário 1 — Manter 8 bits + dither configurável (sem quebrar a craft)
- **O que é:** manter `RasterSource::read → ColorImage`, com o **dither
  determinístico** já implementado; expor intensidade/liga-desliga por preferência.
- **Esforço:** **baixo** (dither já existe; falta só a opção na UI).
- **Riscos:** baixíssimo. Não cobre *banding* em export de 8 bits externo, mas
  cobre a tela.
- **Fidelidade:** o Krita não usa dither (usa 16 bits); visualmente o dither
  aproxima o resultado no zoom.

### Cenário 2 — Camada híbrida: textura wgpu `Rgba16Float` só no viewport
- **O que é:** render callbacks do `egui_wgpu` para desenhar **só o canvas**
  numa textura 16 bits própria (quad + shader), mantendo o resto da UI no egui.
  O adapter passa a ter um caminho 16 bits; `DetailPlan` reimplementado no
  callback (ou exportado do craft).
- **Esforço:** **médio–alto** (callback wgpu, shader, sRGB/linear, mip/LOD,
  integração com `DetailPlan`/dirty rects, testes de pixel).
- **Riscos:** médio–alto (dois caminhos de render; fragilidade em updates da
  craft; desempenho de upload 2×; manutenção).
- **Fidelidade:** alta (igual ao Krita em profundidade de textura).

### Cenário 3 — Estender o contrato de exibição da craft para 16 bits
- **O que é:** contribuir/alterar o `ui-contract` (`RasterSource::read`,
  `TextureStore`) e o `epaint`/`egui-wgpu` para aceitar `Rgba16Float`.
- **Esforço:** **alto** (mexe no upstream da craft e possivelmente no epaint).
- **Riscos:** alto (dependência de upstream, versionamento, ADR-0018).
- **Fidelidade:** máxima e sustentável — mas é um projeto de semanas/meses e
  fora do controle do crita.

### Tabela comparativa

| Critério | C1: 8 bits + dither | C2: híbrido wgpu 16F (viewport) | C3: craft 16F nativo |
|---|---|---|---|
| Resolve banding na tela | ✅ (disfarça) | ✅ | ✅ |
| Resolve ripple de borda (size dinâmico) | ❌ (é stroke-AA) | ❌ (é stroke-AA) | ❌ (é stroke-AA) |
| Esforço | Baixo | Médio–alto | Alto |
| Risco/regressão | Mínimo | Médio–alto | Alto |
| Memória/VRAM de tela | 31 MB | 62 MB | 62 MB |
| Custo no hot path de pintura | 0 | 0 | 0 |
| Mantém ADR-0018 (canvas do craft) | ✅ | ⚠️ (caminho paralelo) | ❌ (altera craft) |
| Manutenção vs. upstream | Baixa | Alta | Muito alta |
| Fidelidade ao Krita (16 bits) | Aproximada | Alta | Máxima |

### Recomendação

**Adotar o Cenário 1 agora; adiar C2/C3.** Motivos:
1. O ganho de 16 bits é só sobre o **banding**, que o **dither** já cobre na
   tela de forma determinística e sem custo no hot path.
2. O sintoma mais incômodo que restou (**ripple de borda por Size dinâmico**)
   **não é resolvido por 16 bits** — exige *stroke anti-aliasing* / amostragem
   densa adaptativa, que são features do Pixel Brush (não de profundidade de
   textura).
3. C2/C3 trazem custo de memória 2×, caminho de render paralelo (fragilidade e
   manutenção) e conflito com o ADR-0018 — por um benefício marginal sobre o
   dither.

### Critérios para “executar agora” vs. “adiar”

**Executar C2 (híbrido) somente se, cumulativamente:**
- o dither determinístico **não** bastar para um usuário real em zoom máximo
  (ex.: impressão/export em 16 bits exigido pelo fluxo de trabalho), **e**
- houver budget para manter um caminho wgpu paralelo (testes de pixel, sRGB,
  mip/LOD) sem regredir o caminho egui.

**Adiar (manter C1) enquanto:**
- o foco é **paridade funcional do Pixel Brush** — `Saturation`, `Value`,
  `Texture`, `Masked Brush`, `stroke-AA` — pois isso tem **impacto direto e
  maior** na sensação de pintura do que a profundidade da textura de tela; o
  banding já está disfarçado pelo dither.

### Trabalho relacionado que vale mais que 16 bits (ordem sugerida)
1. **Stroke-AA / spacing adaptativo** para o ripple de borda (Size dinâmico) —
   é o resíduo visível que resta.
2. Completar **Saturation/Value/Texture/Masked Brush** do Pixel Brush (features
   de pintura).
3. Só então reavaliar **C2** se o banding ainda incomodar em uso real.

## Consequências

- **Positivas:** decide-se com dados; evita um refactor caro e frágil de display;
  documenta o limite (8 bits do epaint) e o porquê do dither.
- **Negativas:** a tela continua 8 bits (banding tratado por dither, não por
  precisão); um export de 8 bits ainda pode bandear fora da tela.
- **Reversível:** sim — o dither é configurável; C2 pode ser adicionado depois
  sem alterar a engine.
