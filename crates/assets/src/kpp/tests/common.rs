/// Builds a `.kpp`: a grayscale PNG with a `tEXt` chunk keyword "preset".
pub(super) fn kpp_png(xml: &str) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(std::io::Cursor::new(&mut out), 8, 8);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::Eight);
        enc.add_text_chunk("preset".to_string(), xml.to_string())
            .unwrap();
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&[128u8; 64]).unwrap();
    }
    out
}

pub(super) const PRESET: &str = r#"<Preset name="Ink Brush" paintopid="paintbrush">
        <Opacity>0.8</Opacity>
        <Flow>0.6</Flow>
        <Spacing>10</Spacing>
        <PaintingMode>Wash</PaintingMode>
        <Eraser>false</Eraser>
        <ColorMixMode>spectral</ColorMixMode>
        <Size isChecked="true" useCurve="true" curveMode="0" strength="1.0" curve="0,0;1,1">
            <Pressure isActive="true" curve="0,0;1,1"/>
        </Size>
        <Texture isEnabled="true" textureName="paper.pat">
            <strength>0.4</strength>
            <scale>0.5</scale>
        </Texture>
        <MaskedBrush/>
        <ColorSource>2</ColorSource>
    </Preset>"#;

/// A real Krita 5.x `.kpp` XML: `<param name=…>` shape with an escaped
/// inner `brush_definition` XML carrying a `<MaskGenerator>`.
pub(super) const REAL_PRESET: &str = r#"<Preset paintopid="paintbrush" name="Wet Ink">
        <param name="OpacityValue" type="float">204</param>
        <param name="FlowValue" type="float">0.75</param>
        <param name="PaintOpAction" type="int">2</param>
        <param name="PressureSize" type="bool">true</param>
        <param name="CurveSize" type="string">0,0;1,1</param>
        <param name="SizeUseCurve" type="bool">true</param>
        <param name="SizeCurveMode" type="int">0</param>
        <param name="SizeStrength" type="float">1.0</param>
        <param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.15" angle="0.523599"><MaskGenerator type="circle" diameter="40" ratio="0.5" spikes="4" hfade="0.9" vfade="0.8" antialiasEdges="1"/></Brush>]]></param>
        <param name="Texture/Pattern/Enabled" type="bool">true</param>
        <param name="Texture/Pattern/PatternFileName" type="string">paper.pat</param>
        <param name="Texture/Pattern/Strength" type="float">0.4</param>
        <param name="Texture/Pattern/Scale" type="float">0.98</param>
        <param name="Texture/Pattern/TexturingMode" type="int">12</param>
        <param name="Texture/Pattern/SoftTexturing" type="bool">true</param>
        <param name="Texture/Pattern/Brightness" type="float">-0.25</param>
        <param name="Texture/Pattern/Contrast" type="float">1.03</param>
        <param name="Texture/Pattern/NeutralPoint" type="float">0.4</param>
        <param name="Texture/Pattern/CutoffPolicy" type="int">2</param>
        <param name="Texture/Pattern/CutoffLeft" type="int">91</param>
        <param name="Texture/Pattern/CutoffRight" type="int">255</param>
        <param name="Texture/Pattern/OffsetX" type="float">3</param>
        <param name="Texture/Pattern/OffsetY" type="float">4</param>
        <param name="Texture/Pattern/MaximumOffsetX" type="float">256</param>
        <param name="Texture/Pattern/MaximumOffsetY" type="float">128</param>
        <param name="Texture/Pattern/isRandomOffsetX" type="bool">true</param>
        <param name="Texture/Pattern/isRandomOffsetY" type="bool">false</param>
        <param name="Texture/Pattern/Invert" type="bool">true</param>
        <param name="Texture/Pattern/AutoInvertForEraser" type="bool">true</param>
        <param name="smoothingType" type="int">3</param>
        <param name="smoothnessDistanceMax" type="float">80</param>
        <param name="tailAggressiveness" type="float">0.3</param>
        <param name="airbrushEnabled" type="bool">true</param>
        <param name="airbrushRate" type="float">15</param>
        <param name="MaskedBrush" type="string">x</param>
    </Preset>"#;
