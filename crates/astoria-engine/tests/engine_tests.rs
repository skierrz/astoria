use astoria_engine::{
    are_flush_touching, bgra, bgra_to_rgba, draw_bevel_button, draw_context_menu,
    draw_modern_eq_window, draw_modern_main_window, draw_modern_playlist_window, draw_text_5x7,
    draw_tooltip_pill, measure_context_menu, measure_text_5x7, region_mask_to_rects, rgb,
    scale_dirty_rect, BgraSurface, ButtonVisualState, ContextMenuItem, ControlFlow, DirtyRect,
    DockLayout, DockWindowId, GhostOutlineSpec, HostError, HostEvent, KeyCode, Modifiers,
    MouseButton, MoveResizeMode, PlatformHost, ScaleQuality, ScreenRect, UiColors,
    WindowCreateConfig, DEFAULT_SNAP_PX, FONT_5X7,
};
use astoria_wsz::bmp::RgbaImage;
use astoria_wsz::{
    ClassicPlayState, ClassicRenderState, ClassicRepeatMode, ClassicShuffleMode, ClassicTrackRow,
    ClassicVisMode, WszSkin, EQ_HEIGHT, MAIN_HEIGHT, PL_HEIGHT, SHADE_HEIGHT, WINAMP_WIDTH,
};

// ---------------------------------------------------------------------------
// Minimal zero-dependency serde round-trip harness for unit testing Serialize + Deserialize
// ---------------------------------------------------------------------------

mod mini_serde {
    use serde::de::{self, Deserialize, DeserializeSeed, MapAccess, Visitor};
    use serde::ser::{self, Serialize};
    use std::fmt;

    #[derive(Debug, Clone)]
    pub enum Token {
        Bool(bool),
        I32(i32),
        U16(u16),
        U32(u32),
        Str(String),
        StructStart,
        Field(&'static str),
        StructEnd,
        UnitVariant(&'static str),
    }

    #[derive(Debug)]
    pub struct MiniErr(String);

    impl fmt::Display for MiniErr {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(&self.0)
        }
    }

    impl std::error::Error for MiniErr {}

    impl ser::Error for MiniErr {
        fn custom<T: fmt::Display>(msg: T) -> Self {
            Self(msg.to_string())
        }
    }

    impl de::Error for MiniErr {
        fn custom<T: fmt::Display>(msg: T) -> Self {
            Self(msg.to_string())
        }
    }

    struct TokSer {
        tokens: Vec<Token>,
    }

    impl<'a> ser::Serializer for &'a mut TokSer {
        type Ok = ();
        type Error = MiniErr;
        type SerializeSeq = Self;
        type SerializeTuple = Self;
        type SerializeTupleStruct = Self;
        type SerializeTupleVariant = Self;
        type SerializeMap = Self;
        type SerializeStruct = Self;
        type SerializeStructVariant = Self;

        fn serialize_bool(self, v: bool) -> Result<(), MiniErr> {
            self.tokens.push(Token::Bool(v));
            Ok(())
        }
        fn serialize_i8(self, v: i8) -> Result<(), MiniErr> {
            self.serialize_i32(v as i32)
        }
        fn serialize_i16(self, v: i16) -> Result<(), MiniErr> {
            self.serialize_i32(v as i32)
        }
        fn serialize_i32(self, v: i32) -> Result<(), MiniErr> {
            self.tokens.push(Token::I32(v));
            Ok(())
        }
        fn serialize_i64(self, v: i64) -> Result<(), MiniErr> {
            self.serialize_i32(v as i32)
        }
        fn serialize_u8(self, v: u8) -> Result<(), MiniErr> {
            self.serialize_u32(v as u32)
        }
        fn serialize_u16(self, v: u16) -> Result<(), MiniErr> {
            self.tokens.push(Token::U16(v));
            Ok(())
        }
        fn serialize_u32(self, v: u32) -> Result<(), MiniErr> {
            self.tokens.push(Token::U32(v));
            Ok(())
        }
        fn serialize_u64(self, v: u64) -> Result<(), MiniErr> {
            self.serialize_u32(v as u32)
        }
        fn serialize_f32(self, _v: f32) -> Result<(), MiniErr> {
            Err(MiniErr("unsupported f32".into()))
        }
        fn serialize_f64(self, _v: f64) -> Result<(), MiniErr> {
            Err(MiniErr("unsupported f64".into()))
        }
        fn serialize_char(self, _v: char) -> Result<(), MiniErr> {
            Err(MiniErr("unsupported char".into()))
        }
        fn serialize_str(self, v: &str) -> Result<(), MiniErr> {
            self.tokens.push(Token::Str(v.to_string()));
            Ok(())
        }
        fn serialize_bytes(self, _v: &[u8]) -> Result<(), MiniErr> {
            Err(MiniErr("unsupported bytes".into()))
        }
        fn serialize_none(self) -> Result<(), MiniErr> {
            Err(MiniErr("unsupported none".into()))
        }
        fn serialize_some<T: ?Sized + Serialize>(self, _v: &T) -> Result<(), MiniErr> {
            Err(MiniErr("unsupported some".into()))
        }
        fn serialize_unit(self) -> Result<(), MiniErr> {
            Ok(())
        }
        fn serialize_unit_struct(self, _name: &'static str) -> Result<(), MiniErr> {
            Ok(())
        }
        fn serialize_unit_variant(
            self,
            _name: &'static str,
            _variant_index: u32,
            variant: &'static str,
        ) -> Result<(), MiniErr> {
            self.tokens.push(Token::UnitVariant(variant));
            Ok(())
        }
        fn serialize_newtype_struct<T: ?Sized + Serialize>(
            self,
            _name: &'static str,
            value: &T,
        ) -> Result<(), MiniErr> {
            value.serialize(self)
        }
        fn serialize_newtype_variant<T: ?Sized + Serialize>(
            self,
            _name: &'static str,
            _idx: u32,
            _variant: &'static str,
            _val: &T,
        ) -> Result<(), MiniErr> {
            Err(MiniErr("unsupported newtype variant".into()))
        }
        fn serialize_seq(self, _len: Option<usize>) -> Result<Self::SerializeSeq, MiniErr> {
            Ok(self)
        }
        fn serialize_tuple(self, _len: usize) -> Result<Self::SerializeTuple, MiniErr> {
            Ok(self)
        }
        fn serialize_tuple_struct(
            self,
            _name: &'static str,
            _len: usize,
        ) -> Result<Self::SerializeTupleStruct, MiniErr> {
            Ok(self)
        }
        fn serialize_tuple_variant(
            self,
            _name: &'static str,
            _idx: u32,
            _variant: &'static str,
            _len: usize,
        ) -> Result<Self::SerializeTupleVariant, MiniErr> {
            Err(MiniErr("unsupported tuple variant".into()))
        }
        fn serialize_map(self, _len: Option<usize>) -> Result<Self::SerializeMap, MiniErr> {
            Ok(self)
        }
        fn serialize_struct(
            self,
            _name: &'static str,
            _len: usize,
        ) -> Result<Self::SerializeStruct, MiniErr> {
            self.tokens.push(Token::StructStart);
            Ok(self)
        }
        fn serialize_struct_variant(
            self,
            _name: &'static str,
            _idx: u32,
            _variant: &'static str,
            _len: usize,
        ) -> Result<Self::SerializeStructVariant, MiniErr> {
            Err(MiniErr("unsupported struct variant".into()))
        }
    }

    impl<'a> ser::SerializeSeq for &'a mut TokSer {
        type Ok = ();
        type Error = MiniErr;
        fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), MiniErr> {
            value.serialize(&mut **self)
        }
        fn end(self) -> Result<(), MiniErr> {
            Ok(())
        }
    }

    impl<'a> ser::SerializeTuple for &'a mut TokSer {
        type Ok = ();
        type Error = MiniErr;
        fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), MiniErr> {
            value.serialize(&mut **self)
        }
        fn end(self) -> Result<(), MiniErr> {
            Ok(())
        }
    }

    impl<'a> ser::SerializeTupleStruct for &'a mut TokSer {
        type Ok = ();
        type Error = MiniErr;
        fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), MiniErr> {
            value.serialize(&mut **self)
        }
        fn end(self) -> Result<(), MiniErr> {
            Ok(())
        }
    }

    impl<'a> ser::SerializeTupleVariant for &'a mut TokSer {
        type Ok = ();
        type Error = MiniErr;
        fn serialize_field<T: ?Sized + Serialize>(&mut self, _value: &T) -> Result<(), MiniErr> {
            Err(MiniErr("unsupported".into()))
        }
        fn end(self) -> Result<(), MiniErr> {
            Err(MiniErr("unsupported".into()))
        }
    }

    impl<'a> ser::SerializeMap for &'a mut TokSer {
        type Ok = ();
        type Error = MiniErr;
        fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<(), MiniErr> {
            key.serialize(&mut **self)
        }
        fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), MiniErr> {
            value.serialize(&mut **self)
        }
        fn end(self) -> Result<(), MiniErr> {
            Ok(())
        }
    }

    impl<'a> ser::SerializeStruct for &'a mut TokSer {
        type Ok = ();
        type Error = MiniErr;
        fn serialize_field<T: ?Sized + Serialize>(
            &mut self,
            key: &'static str,
            value: &T,
        ) -> Result<(), MiniErr> {
            self.tokens.push(Token::Field(key));
            value.serialize(&mut **self)
        }
        fn end(self) -> Result<(), MiniErr> {
            self.tokens.push(Token::StructEnd);
            Ok(())
        }
    }

    impl<'a> ser::SerializeStructVariant for &'a mut TokSer {
        type Ok = ();
        type Error = MiniErr;
        fn serialize_field<T: ?Sized + Serialize>(
            &mut self,
            _key: &'static str,
            _value: &T,
        ) -> Result<(), MiniErr> {
            Err(MiniErr("unsupported".into()))
        }
        fn end(self) -> Result<(), MiniErr> {
            Err(MiniErr("unsupported".into()))
        }
    }

    struct TokDe<'a> {
        tokens: &'a [Token],
        pos: usize,
    }

    impl<'a> TokDe<'a> {
        fn next(&mut self) -> Result<&'a Token, MiniErr> {
            let tok = self
                .tokens
                .get(self.pos)
                .ok_or_else(|| MiniErr("unexpected eof".into()))?;
            self.pos += 1;
            Ok(tok)
        }
        fn peek(&self) -> Option<&'a Token> {
            self.tokens.get(self.pos)
        }
    }

    struct StructMap<'a, 'b>(&'b mut TokDe<'a>);

    impl<'de, 'b> MapAccess<'de> for StructMap<'de, 'b> {
        type Error = MiniErr;

        fn next_key_seed<K: DeserializeSeed<'de>>(
            &mut self,
            seed: K,
        ) -> Result<Option<K::Value>, MiniErr> {
            match self.0.peek() {
                Some(Token::StructEnd) => {
                    self.0.pos += 1;
                    Ok(None)
                }
                Some(Token::Field(_)) => seed.deserialize(&mut *self.0).map(Some),
                other => Err(MiniErr(format!("expected field or end, got {other:?}"))),
            }
        }

        fn next_value_seed<V: DeserializeSeed<'de>>(
            &mut self,
            seed: V,
        ) -> Result<V::Value, MiniErr> {
            seed.deserialize(&mut *self.0)
        }
    }

    struct UnitEnumAccess<'a>(&'a str);

    impl<'de> de::EnumAccess<'de> for UnitEnumAccess<'de> {
        type Error = MiniErr;
        type Variant = Self;
        fn variant_seed<V: DeserializeSeed<'de>>(
            self,
            seed: V,
        ) -> Result<(V::Value, Self::Variant), MiniErr> {
            let val = seed.deserialize(de::value::StrDeserializer::<MiniErr>::new(self.0))?;
            Ok((val, self))
        }
    }

    impl<'de> de::VariantAccess<'de> for UnitEnumAccess<'de> {
        type Error = MiniErr;
        fn unit_variant(self) -> Result<(), MiniErr> {
            Ok(())
        }
        fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, _seed: T) -> Result<T::Value, MiniErr> {
            Err(MiniErr("unsupported".into()))
        }
        fn tuple_variant<V: Visitor<'de>>(self, _len: usize, _visitor: V) -> Result<V::Value, MiniErr> {
            Err(MiniErr("unsupported".into()))
        }
        fn struct_variant<V: Visitor<'de>>(
            self,
            _fields: &'static [&'static str],
            _visitor: V,
        ) -> Result<V::Value, MiniErr> {
            Err(MiniErr("unsupported".into()))
        }
    }

    impl<'de, 'b> de::Deserializer<'de> for &'b mut TokDe<'de> {
        type Error = MiniErr;

        fn deserialize_any<V: Visitor<'de>>(self, _v: V) -> Result<V::Value, MiniErr> {
            Err(MiniErr("deserialize_any unsupported".into()))
        }
        fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, MiniErr> {
            match self.next()? {
                Token::Bool(b) => visitor.visit_bool(*b),
                other => Err(MiniErr(format!("expected bool, got {other:?}"))),
            }
        }
        fn deserialize_i8<V: Visitor<'de>>(self, v: V) -> Result<V::Value, MiniErr> {
            self.deserialize_i32(v)
        }
        fn deserialize_i16<V: Visitor<'de>>(self, v: V) -> Result<V::Value, MiniErr> {
            self.deserialize_i32(v)
        }
        fn deserialize_i32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, MiniErr> {
            match self.next()? {
                Token::I32(n) => visitor.visit_i32(*n),
                other => Err(MiniErr(format!("expected i32, got {other:?}"))),
            }
        }
        fn deserialize_i64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, MiniErr> {
            self.deserialize_i32(v)
        }
        fn deserialize_u8<V: Visitor<'de>>(self, v: V) -> Result<V::Value, MiniErr> {
            self.deserialize_u32(v)
        }
        fn deserialize_u16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, MiniErr> {
            match self.next()? {
                Token::U16(n) => visitor.visit_u16(*n),
                other => Err(MiniErr(format!("expected u16, got {other:?}"))),
            }
        }
        fn deserialize_u32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, MiniErr> {
            match self.next()? {
                Token::U32(n) => visitor.visit_u32(*n),
                other => Err(MiniErr(format!("expected u32, got {other:?}"))),
            }
        }
        fn deserialize_u64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, MiniErr> {
            self.deserialize_u32(v)
        }
        fn deserialize_f32<V: Visitor<'de>>(self, _v: V) -> Result<V::Value, MiniErr> {
            Err(MiniErr("unsupported".into()))
        }
        fn deserialize_f64<V: Visitor<'de>>(self, _v: V) -> Result<V::Value, MiniErr> {
            Err(MiniErr("unsupported".into()))
        }
        fn deserialize_char<V: Visitor<'de>>(self, _v: V) -> Result<V::Value, MiniErr> {
            Err(MiniErr("unsupported".into()))
        }
        fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, MiniErr> {
            match self.next()? {
                Token::Str(s) => visitor.visit_borrowed_str(s),
                Token::Field(f) => visitor.visit_borrowed_str(f),
                other => Err(MiniErr(format!("expected str, got {other:?}"))),
            }
        }
        fn deserialize_string<V: Visitor<'de>>(self, v: V) -> Result<V::Value, MiniErr> {
            self.deserialize_str(v)
        }
        fn deserialize_bytes<V: Visitor<'de>>(self, _v: V) -> Result<V::Value, MiniErr> {
            Err(MiniErr("unsupported".into()))
        }
        fn deserialize_byte_buf<V: Visitor<'de>>(self, _v: V) -> Result<V::Value, MiniErr> {
            Err(MiniErr("unsupported".into()))
        }
        fn deserialize_option<V: Visitor<'de>>(self, _v: V) -> Result<V::Value, MiniErr> {
            Err(MiniErr("unsupported".into()))
        }
        fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, MiniErr> {
            visitor.visit_unit()
        }
        fn deserialize_unit_struct<V: Visitor<'de>>(
            self,
            _name: &'static str,
            visitor: V,
        ) -> Result<V::Value, MiniErr> {
            visitor.visit_unit()
        }
        fn deserialize_newtype_struct<V: Visitor<'de>>(
            self,
            _name: &'static str,
            visitor: V,
        ) -> Result<V::Value, MiniErr> {
            visitor.visit_newtype_struct(self)
        }
        fn deserialize_seq<V: Visitor<'de>>(self, _v: V) -> Result<V::Value, MiniErr> {
            Err(MiniErr("unsupported seq".into()))
        }
        fn deserialize_tuple<V: Visitor<'de>>(
            self,
            _len: usize,
            _v: V,
        ) -> Result<V::Value, MiniErr> {
            Err(MiniErr("unsupported tuple".into()))
        }
        fn deserialize_tuple_struct<V: Visitor<'de>>(
            self,
            _name: &'static str,
            _len: usize,
            _v: V,
        ) -> Result<V::Value, MiniErr> {
            Err(MiniErr("unsupported tuple struct".into()))
        }
        fn deserialize_map<V: Visitor<'de>>(self, _v: V) -> Result<V::Value, MiniErr> {
            Err(MiniErr("unsupported map".into()))
        }
        fn deserialize_struct<V: Visitor<'de>>(
            self,
            _name: &'static str,
            _fields: &'static [&'static str],
            visitor: V,
        ) -> Result<V::Value, MiniErr> {
            match self.next()? {
                Token::StructStart => visitor.visit_map(StructMap(self)),
                other => Err(MiniErr(format!("expected struct start, got {other:?}"))),
            }
        }
        fn deserialize_enum<V: Visitor<'de>>(
            self,
            _name: &'static str,
            _variants: &'static [&'static str],
            visitor: V,
        ) -> Result<V::Value, MiniErr> {
            match self.next()? {
                Token::UnitVariant(v) => visitor.visit_enum(UnitEnumAccess(v)),
                other => Err(MiniErr(format!("expected unit variant, got {other:?}"))),
            }
        }
        fn deserialize_identifier<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, MiniErr> {
            self.deserialize_str(visitor)
        }
        fn deserialize_ignored_any<V: Visitor<'de>>(self, _v: V) -> Result<V::Value, MiniErr> {
            Err(MiniErr("unsupported ignored".into()))
        }
    }

    pub fn roundtrip<T>(value: &T) -> T
    where
        T: Serialize + for<'de> Deserialize<'de>,
    {
        let mut ser = TokSer { tokens: Vec::new() };
        value.serialize(&mut ser).expect("serialize failed");
        let mut de = TokDe {
            tokens: &ser.tokens,
            pos: 0,
        };
        let out = T::deserialize(&mut de).expect("deserialize failed");
        assert_eq!(de.pos, ser.tokens.len(), "trailing unconsumed tokens");
        out
    }
}

// ---------------------------------------------------------------------------
// 1. Magnetic 3-Window Winamp 2.91 Docking Engine Tests
// ---------------------------------------------------------------------------

#[test]
fn dock_default_stacked_flush_contact_and_rigid_main_drag() {
    let mut layout = DockLayout::default_stacked(100, 100, 100, PL_HEIGHT, 1.0);
    assert_eq!(layout.main.rect, ScreenRect::new(100, 100, 275, 116));
    assert_eq!(layout.eq.rect, ScreenRect::new(100, 216, 275, 116));
    assert_eq!(layout.playlist.rect, ScreenRect::new(100, 332, 275, 145));

    // Zero 1px gaps between stacked windows
    assert_eq!(layout.main.rect.bottom(), layout.eq.rect.y);
    assert_eq!(layout.eq.rect.bottom(), layout.playlist.rect.y);
    assert!(are_flush_touching(layout.main.rect, layout.eq.rect));
    assert!(are_flush_touching(layout.eq.rect, layout.playlist.rect));

    let cluster = layout.docked_cluster_from_main();
    assert_eq!(cluster.len(), 3);
    assert!(cluster.contains(&DockWindowId::Main));
    assert!(cluster.contains(&DockWindowId::Eq));
    assert!(cluster.contains(&DockWindowId::Playlist));

    // Dragging Main moves Main + EQ + Playlist rigidly together
    let monitors = [ScreenRect::new(0, 0, 1920, 1080)];
    let moved = layout.compute_drag_positions(DockWindowId::Main, 55, 40, &monitors, DEFAULT_SNAP_PX);
    assert_eq!(moved.len(), 3);
    layout.apply_positions(&moved);
    assert_eq!(layout.main.rect, ScreenRect::new(155, 140, 275, 116));
    assert_eq!(layout.eq.rect, ScreenRect::new(155, 256, 275, 116));
    assert_eq!(layout.playlist.rect, ScreenRect::new(155, 372, 275, 145));
}

#[test]
fn dock_winamp_291_main_master_anchor_shift_detach_and_corner_flushness() {
    let mut layout = DockLayout::default_stacked(300, 300, 100, PL_HEIGHT, 1.0);
    // Re-dock Playlist directly ABOVE Main, and EQ flush to the RIGHT of Playlist (L-shape)
    layout.playlist.rect = ScreenRect::new(300, 300 - 145, 275, 145);
    layout.eq.rect = ScreenRect::new(300 + 275, 300 - 145, 275, 116);

    assert_eq!(layout.playlist.rect.bottom(), layout.main.rect.y);
    assert_eq!(layout.playlist.rect.right(), layout.eq.rect.x);
    assert!(are_flush_touching(layout.playlist.rect, layout.main.rect));
    assert!(!are_flush_touching(
        ScreenRect::new(300, 300 - 146, 275, 145),
        layout.main.rect
    ));

    let cluster = layout.docked_cluster_from_main();
    assert_eq!(cluster.len(), 3);
    assert!(cluster.contains(&DockWindowId::Main));
    assert!(cluster.contains(&DockWindowId::Playlist));
    assert!(cluster.contains(&DockWindowId::Eq));

    let monitors = [ScreenRect::new(0, 0, 1920, 1080)];
    // Authentic Winamp 2.91 rule: dragging Main ALWAYS moves the entire transitively docked cluster rigidly
    let moved =
        layout.compute_drag_positions(DockWindowId::Main, 80, 25, &monitors, DEFAULT_SNAP_PX);
    assert_eq!(moved.len(), 3);
    layout.apply_positions(&moved);

    assert_eq!(layout.main.rect, ScreenRect::new(380, 325, 275, 116));
    assert_eq!(layout.playlist.rect, ScreenRect::new(380, 180, 275, 145));
    assert_eq!(layout.eq.rect, ScreenRect::new(655, 180, 275, 116));
    assert_eq!(layout.playlist.rect.bottom(), layout.main.rect.y);
    assert_eq!(layout.playlist.rect.right(), layout.eq.rect.x);

    // Non-Main windows (Playlist, EQ) always detach individually when dragged
    let detach_pl =
        layout.compute_drag_positions(DockWindowId::Playlist, 0, -60, &monitors, DEFAULT_SNAP_PX);
    assert_eq!(detach_pl.len(), 1);
    assert_eq!(detach_pl[0].0, DockWindowId::Playlist);

    // Holding Shift (`detach_cluster = true`, `snap_px = 0`) drags Main alone and bypasses snapping
    let shift_main = layout.compute_drag_positions_with_opts(
        DockWindowId::Main,
        4,
        4,
        &monitors,
        0,
        true,
    );
    assert_eq!(shift_main.len(), 1);
    assert_eq!(shift_main[0].0, DockWindowId::Main);
    assert_eq!(shift_main[0].1, ScreenRect::new(384, 329, 275, 116));

    // Corner anti-overlap resolution: dragging EQ near Main's bottom-right corner snaps flush without overlap
    let mut corner = DockLayout::default_stacked(200, 200, 100, PL_HEIGHT, 1.0);
    corner.eq.rect = ScreenRect::new(700, 500, 275, 116);
    corner.playlist.visible = false;
    // Target Main.right=475, Main.bottom=316 -> move EQ to (472, 312) (within 10px of both edges!)
    let snapped = corner.compute_drag_positions(
        DockWindowId::Eq,
        472 - 700,
        312 - 500,
        &monitors,
        DEFAULT_SNAP_PX,
    );
    assert_eq!(snapped.len(), 1);
    assert_eq!(
        snapped[0].1.intersection_area(corner.main.rect),
        0,
        "corner snap must resolve cleanly flush with zero overlap"
    );

    // 5th dockable Options window: toggle expanded 275 <-> 400 and dock flush
    let mut opts_layout = DockLayout::default_stacked(100, 100, 100, PL_HEIGHT, 1.0);
    opts_layout.options.visible = true;
    assert_eq!(opts_layout.options_width, astoria_wsz::OPTIONS_MIN_WIDTH);
    opts_layout.toggle_options_expanded(1.0);
    assert_eq!(opts_layout.options_width, astoria_wsz::OPTIONS_EXPANDED_WIDTH);
    assert_eq!(opts_layout.options.rect.w, astoria_wsz::OPTIONS_EXPANDED_WIDTH as i32);
    opts_layout.toggle_options_expanded(1.0);
    assert_eq!(opts_layout.options_width, astoria_wsz::OPTIONS_MIN_WIDTH);
}

#[test]
fn dock_detach_eq_to_right_of_main_snaps_magnetically_x_flush_and_y_aligned() {
    let mut layout = DockLayout::default_stacked(100, 100, 100, PL_HEIGHT, 1.0);
    let monitors = [ScreenRect::new(0, 0, 1920, 1080)];

    // Drag EQ from (100, 216) to (380, 106): 5px right of Main.right (375) and 6px below Main.y (100)
    let raw_dx = 380 - layout.eq.rect.x;
    let raw_dy = 106 - layout.eq.rect.y;
    let moved = layout.compute_drag_positions(DockWindowId::Eq, raw_dx, raw_dy, &monitors, DEFAULT_SNAP_PX);

    // Detaching EQ MUST only move EQ (leaving Main and Playlist in place)
    assert_eq!(moved.len(), 1);
    assert_eq!(moved[0].0, DockWindowId::Eq);
    assert_eq!(moved[0].1, ScreenRect::new(375, 100, 275, 116));

    layout.apply_positions(&moved);
    assert_eq!(layout.eq.rect.x, layout.main.rect.right());
    assert_eq!(layout.eq.rect.y, layout.main.rect.y);

    // Playlist is now detached from Main+EQ because EQ moved out from between them
    let cluster = layout.docked_cluster_from_main();
    assert_eq!(cluster, vec![DockWindowId::Main, DockWindowId::Eq]);
}

#[test]
fn dock_monitor_edge_snapping_across_dual_monitors() {
    let mon0 = ScreenRect::new(0, 0, 1920, 1080);
    let mon1 = ScreenRect::new(1920, 0, 1920, 1080);
    let monitors = [mon0, mon1];

    // 1. Snap cluster left/top to Monitor 0 origin (within 10px)
    let layout = DockLayout::default_stacked(100, 100, 100, PL_HEIGHT, 1.0);
    let moved_origin =
        layout.compute_drag_positions(DockWindowId::Main, -94, -93, &monitors, DEFAULT_SNAP_PX);
    assert_eq!(moved_origin[0].1.x, 0);
    assert_eq!(moved_origin[0].1.y, 0);

    // 2. Snap right edge of cluster against Monitor 0 right edge (1920)
    // Main.x = 100, Main.right = 375 -> move +1540 => Main.right = 1915 (5px left of 1920)
    let moved_seam_left =
        layout.compute_drag_positions(DockWindowId::Main, 1540, 0, &monitors, DEFAULT_SNAP_PX);
    assert_eq!(moved_seam_left[0].1.right(), 1920);

    // 3. Snap left edge of cluster against Monitor 1 left edge (1920)
    // Main.x = 100 -> move +1826 => Main.x = 1926 (6px right of 1920)
    let moved_seam_right =
        layout.compute_drag_positions(DockWindowId::Main, 1826, 0, &monitors, DEFAULT_SNAP_PX);
    assert_eq!(moved_seam_right[0].1.x, 1920);

    // 4. Snap cluster bottom + right edge to Monitor 1 bottom-right corner (3840, 1080)
    // Total stack height = 116 + 116 + 145 = 377; target bottom = 1080 => Main.y = 703
    // Move to Main.x = 3560 (right=3835, 5px off 3840), Main.y = 696 (pl.bottom=1073, 7px off 1080)
    let moved_m1_br =
        layout.compute_drag_positions(DockWindowId::Main, 3460, 596, &monitors, DEFAULT_SNAP_PX);
    let main_r = moved_m1_br
        .iter()
        .find(|&&(id, _)| id == DockWindowId::Main)
        .unwrap()
        .1;
    let pl_r = moved_m1_br
        .iter()
        .find(|&&(id, _)| id == DockWindowId::Playlist)
        .unwrap()
        .1;
    assert_eq!(main_r.right(), 3840);
    assert_eq!(pl_r.bottom(), 1080);
}

#[test]
fn dock_apply_scale_percent_176_preserves_zero_gap_flush_contact() {
    // Case 1: Standard vertical stack
    let mut stacked = DockLayout::default_stacked(120, 80, 100, PL_HEIGHT, 1.0);
    stacked.apply_scale_percent(176, 1.0);
    assert_eq!(stacked.scale_percent, 176);
    assert_eq!(stacked.main.rect.x, 120);
    assert_eq!(stacked.main.rect.y, 80);
    assert_eq!(stacked.main.rect.w, 484);
    assert_eq!(stacked.main.rect.h, 204);
    assert_eq!(stacked.eq.rect.x, 120);
    assert_eq!(stacked.eq.rect.y, stacked.main.rect.bottom());
    assert_eq!(stacked.playlist.rect.x, 120);
    assert_eq!(stacked.playlist.rect.y, stacked.eq.rect.bottom());

    // Case 2: Custom topology (Playlist ABOVE Main, EQ RIGHT of Main)
    let mut custom = DockLayout::default_stacked(400, 400, 100, PL_HEIGHT, 1.0);
    custom.playlist.rect = ScreenRect::new(400, 400 - 145, 275, 145);
    custom.eq.rect = ScreenRect::new(400 + 275, 400, 275, 116);
    custom.apply_scale_percent(176, 1.0);

    assert_eq!(custom.main.rect.x, 400);
    assert_eq!(custom.main.rect.y, 400);
    assert_eq!(custom.playlist.rect.x, custom.main.rect.x);
    assert_eq!(custom.playlist.rect.bottom(), custom.main.rect.y);
    assert_eq!(custom.eq.rect.x, custom.main.rect.right());
    assert_eq!(custom.eq.rect.y, custom.main.rect.y);
}

#[test]
fn dock_apply_pl_height_shifts_below_docked_modules_without_overlap() {
    // Playlist on top, Main flush below Playlist, EQ flush below Main
    let mut layout = DockLayout::default_stacked(100, 245, 100, 145, 1.0);
    layout.playlist.rect = ScreenRect::new(100, 100, 275, 145);
    layout.main.rect = ScreenRect::new(100, 245, 275, 116);
    layout.eq.rect = ScreenRect::new(100, 361, 275, 116);

    // Grow Playlist from 145 -> 232 (+87px): Main and EQ must both shift down by +87px
    layout.apply_pl_height(232, 1.0);
    assert_eq!(layout.pl_height, 232);
    assert_eq!(layout.playlist.rect, ScreenRect::new(100, 100, 275, 232));
    assert_eq!(layout.main.rect, ScreenRect::new(100, 332, 275, 116));
    assert_eq!(layout.eq.rect, ScreenRect::new(100, 448, 275, 116));
    assert_eq!(layout.playlist.rect.intersection_area(layout.main.rect), 0);
    assert_eq!(layout.main.rect.intersection_area(layout.eq.rect), 0);

    // Shrink Playlist from 232 -> 116 (-116px): Main and EQ stay flush below Playlist
    layout.apply_pl_height(116, 1.0);
    assert_eq!(layout.playlist.rect, ScreenRect::new(100, 100, 275, 116));
    assert_eq!(layout.main.rect, ScreenRect::new(100, 216, 275, 116));
    assert_eq!(layout.eq.rect, ScreenRect::new(100, 332, 275, 116));

    // Standard stack (Playlist on bottom): growing Playlist must NOT shift Main or EQ
    let mut normal = DockLayout::default_stacked(100, 100, 100, 145, 1.0);
    normal.apply_pl_height(260, 1.0);
    assert_eq!(normal.main.rect, ScreenRect::new(100, 100, 275, 116));
    assert_eq!(normal.eq.rect, ScreenRect::new(100, 216, 275, 116));
    assert_eq!(normal.playlist.rect, ScreenRect::new(100, 332, 275, 260));
}

#[test]
fn dock_ensure_on_screen_recovers_disconnected_monitor_preserving_cluster() {
    let mut layout = DockLayout::default_stacked(2400, 300, 100, PL_HEIGHT, 1.0);
    let primary_only = [ScreenRect::new(0, 0, 1920, 1080)];

    layout.ensure_on_screen(&primary_only);
    assert!(layout.main.rect.x >= 0 && layout.main.rect.right() <= 1920);
    assert!(layout.main.rect.y >= 0 && layout.playlist.rect.bottom() <= 1080);
    // Rigid cluster flush contact stays intact
    assert_eq!(layout.main.rect.bottom(), layout.eq.rect.y);
    assert_eq!(layout.eq.rect.bottom(), layout.playlist.rect.y);
}

#[test]
fn dock_layout_and_enums_serde_roundtrip() {
    let mut layout = DockLayout::default_stacked(150, 220, 176, 232, 1.0);
    layout.eq.shaded = true;
    layout.playlist.visible = false;

    let restored = mini_serde::roundtrip(&layout);
    assert_eq!(restored, layout);

    assert_eq!(mini_serde::roundtrip(&DockWindowId::Main), DockWindowId::Main);
    assert_eq!(mini_serde::roundtrip(&DockWindowId::Eq), DockWindowId::Eq);
    assert_eq!(
        mini_serde::roundtrip(&DockWindowId::Playlist),
        DockWindowId::Playlist
    );
    assert_eq!(mini_serde::roundtrip(&ScaleQuality::Smooth), ScaleQuality::Smooth);
    assert_eq!(mini_serde::roundtrip(&ScaleQuality::Crisp), ScaleQuality::Crisp);
    assert_eq!(mini_serde::roundtrip(&MoveResizeMode::Ghost), MoveResizeMode::Ghost);
    assert_eq!(
        mini_serde::roundtrip(&MoveResizeMode::FastLive),
        MoveResizeMode::FastLive
    );
}

// ---------------------------------------------------------------------------
// 2. BgraSurface & Fixed-Point Dirty-Rect Scaler Tests
// ---------------------------------------------------------------------------

#[test]
fn surface_dirty_rect_tracking_and_blitting_primitives() {
    let mut surf = BgraSurface::new(64, 32);
    assert_eq!(surf.take_dirty(), Some(DirtyRect::new(0, 0, 64, 32)));
    assert_eq!(surf.take_dirty(), None);

    let amber = rgb(0xF2, 0xB7, 0x49);
    surf.fill_rect(4, 6, 10, 8, amber);
    assert_eq!(surf.dirty(), Some(DirtyRect::new(4, 6, 10, 8)));
    assert_eq!(surf.get_pixel(4, 6), amber);
    assert_eq!(surf.get_pixel(3, 6), 0);

    surf.draw_bevel_rect(20, 10, 12, 10, rgb(0x20, 0x22, 0x28), rgb(0x80, 0x80, 0x80), rgb(0x05, 0x05, 0x05));
    assert_eq!(surf.take_dirty(), Some(DirtyRect::new(4, 6, 28, 14)));
    assert_eq!(surf.get_pixel(20, 10), rgb(0x80, 0x80, 0x80));
    assert_eq!(surf.get_pixel(31, 19), rgb(0x05, 0x05, 0x05));

    // Blit an RgbaImage (verifies RGBA -> BGRA packing)
    let img = RgbaImage::new(4, 3, [0x12, 0x34, 0x56, 0xFF]);
    surf.blit_rgba_image(&img, 40, 2);
    assert_eq!(surf.take_dirty(), Some(DirtyRect::new(40, 2, 4, 3)));
    assert_eq!(surf.get_pixel(41, 3), bgra(0x12, 0x34, 0x56, 0xFF));

    // Blit a sub-rect from external BGRA buffer
    let ext = vec![rgb(0x3F, 0xD8, 0x8A); 16];
    surf.blit_subrect_bgra(&ext, 4, 4, DirtyRect::new(1, 1, 2, 2), 50, 20);
    assert_eq!(surf.take_dirty(), Some(DirtyRect::new(50, 20, 2, 2)));
    assert_eq!(surf.get_pixel(51, 21), rgb(0x3F, 0xD8, 0x8A));
}

#[test]
fn scale_dirty_rect_1_to_1_memcpy_touches_only_dirty_region() {
    let mut src = BgraSurface::new(275, 116);
    src.clear(rgb(0x10, 0x20, 0x30));
    let dirty = DirtyRect::new(24, 43, 76, 16);
    src.fill_rect(24, 43, 76, 16, rgb(0x3F, 0xD8, 0x8A));

    let sentinel = 0xDEAD_BEEFu32;
    let mut dst = vec![sentinel; 275 * 116];

    let written = scale_dirty_rect(&src, dirty, &mut dst, 275, 116, ScaleQuality::Smooth);
    assert_eq!(written, dirty);

    for y in 0..116u32 {
        for x in 0..275u32 {
            let inside = x >= dirty.x && x < dirty.right() && y >= dirty.y && y < dirty.bottom();
            let got = dst[(y * 275 + x) as usize];
            if inside {
                assert_eq!(got, rgb(0x3F, 0xD8, 0x8A));
            } else {
                assert_eq!(got, sentinel, "pixel outside dirty rect ({x},{y}) was modified");
            }
        }
    }
}

#[test]
fn scale_dirty_rect_crisp_2x_touches_only_dst_dirty() {
    let mut src = BgraSurface::new(275, 116);
    src.clear(rgb(0x11, 0x11, 0x11));
    let src_dirty = DirtyRect::new(24, 43, 76, 16);
    for y in 43..59u32 {
        for x in 24..100u32 {
            src.set_pixel(x, y, rgb((x as u8).wrapping_mul(3), (y as u8).wrapping_mul(4), 0xA5));
        }
    }

    let sentinel = 0xCAFE_BABEu32;
    let (dst_w, dst_h) = (550u32, 232u32);
    let mut dst = vec![sentinel; (dst_w * dst_h) as usize];

    let dst_dirty = scale_dirty_rect(&src, src_dirty, &mut dst, dst_w, dst_h, ScaleQuality::Crisp);
    assert_eq!(dst_dirty, DirtyRect::new(48, 86, 152, 32));

    for y in 0..dst_h {
        for x in 0..dst_w {
            let inside = x >= dst_dirty.x
                && x < dst_dirty.right()
                && y >= dst_dirty.y
                && y < dst_dirty.bottom();
            let got = dst[(y * dst_w + x) as usize];
            if inside {
                assert_eq!(got, src.get_pixel(x / 2, y / 2));
            } else {
                assert_eq!(got, sentinel, "Crisp 2x touched outside dst_dirty at ({x},{y})");
            }
        }
    }
}

fn reference_bilinear_f64(src: &BgraSurface, dst_w: u32, dst_h: u32, dx: u32, dy: u32) -> [u8; 4] {
    let u = ((dx as f64 + 0.5) * src.width as f64 / dst_w as f64 - 0.5)
        .clamp(0.0, (src.width - 1) as f64);
    let v = ((dy as f64 + 0.5) * src.height as f64 / dst_h as f64 - 0.5)
        .clamp(0.0, (src.height - 1) as f64);
    let x0 = u.floor() as u32;
    let y0 = v.floor() as u32;
    let x1 = (x0 + 1).min(src.width - 1);
    let y1 = (y0 + 1).min(src.height - 1);
    let fx = u - x0 as f64;
    let fy = v - y0 as f64;

    let c00 = bgra_to_rgba(src.get_pixel(x0, y0));
    let c01 = bgra_to_rgba(src.get_pixel(x1, y0));
    let c10 = bgra_to_rgba(src.get_pixel(x0, y1));
    let c11 = bgra_to_rgba(src.get_pixel(x1, y1));

    let mut out = [0u8; 4];
    for ch in 0..4 {
        let top = c00[ch] as f64 * (1.0 - fx) + c01[ch] as f64 * fx;
        let bot = c10[ch] as f64 * (1.0 - fx) + c11[ch] as f64 * fx;
        let val = top * (1.0 - fy) + bot * fy;
        out[ch] = val.round().clamp(0.0, 255.0) as u8;
    }
    out
}

#[test]
fn scale_dirty_rect_smooth_176_and_2x_accuracy_and_strict_bounds() {
    // Build a smooth 2D RGBA gradient source
    let mut src = BgraSurface::new(275, 116);
    for y in 0..116u32 {
        for x in 0..275u32 {
            let r = ((x * 255) / 274) as u8;
            let g = ((y * 255) / 115) as u8;
            let b = (((x + y) * 255) / (274 + 115)) as u8;
            let a = (128 + (x * 127) / 274) as u8;
            src.set_pixel(x, y, bgra(r, g, b, a));
        }
    }

    for (dst_w, dst_h) in [(484u32, 204u32), (550u32, 232u32)] {
        // 1. Sub-rect dirty write must strictly touch ONLY dst_dirty
        let sentinel = 0xBAAD_F00Du32;
        let mut partial_dst = vec![sentinel; (dst_w * dst_h) as usize];
        let src_dirty = DirtyRect::new(24, 43, 76, 16);
        let dst_dirty =
            scale_dirty_rect(&src, src_dirty, &mut partial_dst, dst_w, dst_h, ScaleQuality::Smooth);
        assert!(!dst_dirty.is_empty());

        for y in 0..dst_h {
            for x in 0..dst_w {
                let inside = x >= dst_dirty.x
                    && x < dst_dirty.right()
                    && y >= dst_dirty.y
                    && y < dst_dirty.bottom();
                let got = partial_dst[(y * dst_w + x) as usize];
                if !inside {
                    assert_eq!(
                        got, sentinel,
                        "Smooth {dst_w}x{dst_h} modified pixel outside dst_dirty at ({x},{y})"
                    );
                } else {
                    let actual = bgra_to_rgba(got);
                    let expected = reference_bilinear_f64(&src, dst_w, dst_h, x, y);
                    for ch in 0..4 {
                        let diff = (actual[ch] as i32 - expected[ch] as i32).abs();
                        assert!(
                            diff <= 1,
                            "Smooth {dst_w}x{dst_h} mismatch at ({x},{y}) ch={ch}: got={} exp={}",
                            actual[ch],
                            expected[ch]
                        );
                    }
                }
            }
        }
    }

    // 2. Solid color preservation must be exact (0 LSB error)
    let mut solid = BgraSurface::new(32, 32);
    let col = bgra(0xF2, 0xB7, 0x49, 0xE5);
    solid.clear(col);
    let mut dst = vec![0u32; 57 * 57];
    let dirty = scale_dirty_rect(&solid, solid.bounds(), &mut dst, 57, 57, ScaleQuality::Smooth);
    assert_eq!(dirty, DirtyRect::new(0, 0, 57, 57));
    assert!(dst.iter().all(|&px| px == col));
}

// ---------------------------------------------------------------------------
// 3. REGION.TXT Run-Length Rectangle Generator Tests
// ---------------------------------------------------------------------------

#[test]
fn region_mask_solid_and_notched_scaled_2x() {
    // Solid mask must merge into exactly 1 rectangle at any target size
    let solid = vec![1u8; 275 * 116];
    let rects_1x = region_mask_to_rects(&solid, 275, 116, 275, 116);
    assert_eq!(rects_1x, vec![ScreenRect::new(0, 0, 275, 116)]);
    let rects_2x = region_mask_to_rects(&solid, 275, 116, 550, 232);
    assert_eq!(rects_2x, vec![ScreenRect::new(0, 0, 550, 232)]);

    // 4x4 notched mask:
    // row 0: 0 1 1 0  (notched corners)
    // row 1: 1 1 1 1  (solid)
    // row 2: 1 0 0 1  (center cutout)
    // row 3: 1 1 1 1  (solid)
    let notched = [
        0u8, 1, 1, 0,
        1,   1, 1, 1,
        1,   0, 0, 1,
        1,   1, 1, 1,
    ];
    let scaled = region_mask_to_rects(&notched, 4, 4, 8, 8);
    assert_eq!(
        scaled,
        vec![
            ScreenRect::new(2, 0, 4, 2),
            ScreenRect::new(0, 2, 8, 2),
            ScreenRect::new(0, 4, 2, 2),
            ScreenRect::new(6, 4, 2, 2),
            ScreenRect::new(0, 6, 8, 2),
        ]
    );
}

// ---------------------------------------------------------------------------
// 4. Zero-Fontdb Bitmap UI & Modernized 275px Deck Tests
// ---------------------------------------------------------------------------

#[test]
fn font_5x7_coverage_measure_and_render() {
    assert_eq!(FONT_5X7.len(), 95);
    assert!(FONT_5X7[0].iter().all(|&row| row == 0), "space glyph must be blank");
    for idx in 1..FONT_5X7.len() {
        assert!(
            FONT_5X7[idx].iter().any(|&row| row != 0),
            "printable ASCII glyph at code {} must have lit pixels",
            idx + 32
        );
    }

    assert_eq!(measure_text_5x7("", 1), (0, 0));
    assert_eq!(measure_text_5x7("A", 1), (5, 7));
    assert_eq!(measure_text_5x7("ASTORIA", 1), (41, 7));
    assert_eq!(measure_text_5x7("ASTORIA", 2), (82, 14));

    let mut surf = BgraSurface::new(120, 30);
    let _ = surf.take_dirty();
    let amber = UiColors::modern().accent;
    draw_text_5x7(&mut surf, 4, 5, "ASTORIA 2026!", amber, 1);
    let dirty = surf.take_dirty().expect("draw_text_5x7 must mark dirty rect");
    assert!(dirty.w > 40 && dirty.h <= 7);

    let lit_count = surf.pixels.iter().filter(|&&px| px == amber).count();
    assert!(lit_count > 50, "expected crisp lit text pixels, found {lit_count}");
}

#[test]
fn tooltip_pill_stays_clamped_inside_275px_and_context_menu_draws() {
    let modern = UiColors::modern();
    let mut surf = BgraSurface::new(WINAMP_WIDTH, MAIN_HEIGHT);

    // Anchor near far-right edge (268, 4) with a wide tooltip label
    let pill_r = draw_tooltip_pill(
        &mut surf,
        ScreenRect::new(264, 3, 9, 9),
        "CLOSE ASTORIA PLAYER",
        &modern,
    );
    assert!(pill_r.x >= 0);
    assert!(pill_r.right() <= WINAMP_WIDTH as i32);
    assert!(pill_r.y >= 0);
    assert!(pill_r.bottom() <= MAIN_HEIGHT as i32);

    // Anchor near far-left bottom edge
    let pill_l = draw_tooltip_pill(
        &mut surf,
        ScreenRect::new(0, 108, 12, 8),
        "PREVIOUS TRACK",
        &modern,
    );
    assert!(pill_l.x >= 0 && pill_l.right() <= WINAMP_WIDTH as i32);
    assert!(pill_l.y >= 0 && pill_l.bottom() <= MAIN_HEIGHT as i32);

    // Test button and context menu with a real sampled .wsz SkinUiPalette
    let skin = WszSkin::default_clean_room();
    let wsz_colors = UiColors::from_wsz(&skin.sample_ui_palette());
    let items = vec![
        ContextMenuItem::new("Play Track").with_shortcut("Enter"),
        ContextMenuItem::new("Shuffle").with_checked(true).with_separator_after(true),
        ContextMenuItem::new("Disabled Option").with_enabled(false),
    ];
    let (mw, mh) = measure_context_menu("TRACK MENU", Some("Artist - Song"), &items);
    let mut menu_surf = BgraSurface::new(mw, mh);
    draw_bevel_button(
        &mut menu_surf,
        ScreenRect::new(0, 0, 40, 14),
        "OK",
        ButtonVisualState::Active,
        &wsz_colors,
    );
    let menu_rect = draw_context_menu(
        &mut menu_surf,
        "TRACK MENU",
        Some("Artist - Song"),
        &items,
        Some(0),
        &wsz_colors,
    );
    assert_eq!(menu_rect, ScreenRect::new(0, 0, mw as i32, mh as i32));
    assert!(menu_surf.pixels.iter().any(|&px| px == wsz_colors.selected_bg));
    assert!(menu_surf.pixels.iter().any(|&px| px == wsz_colors.accent_alt));
}

#[test]
fn modern_deck_windows_render_non_empty_instrument_pixels() {
    let colors = UiColors::modern();
    let mut state = ClassicRenderState::default();
    state.play_state = ClassicPlayState::Playing;
    state.elapsed_secs = 84;
    state.duration_secs = 240;
    state.track_marquee = "DAFT PUNK - VERIDIS QUO".to_string();
    state.shuffle = ClassicShuffleMode::Smart;
    state.repeat = ClassicRepeatMode::One;
    state.spectrum_bars = [
        0.2, 0.5, 0.85, 0.95, 0.7, 0.6, 0.4, 0.8, 0.92, 0.5, 0.3, 0.6, 0.75, 0.4, 0.25, 0.55, 0.7,
        0.35, 0.15,
    ];
    state.spectrum_peaks = [0.95; 19];
    state.eq_bands_db = [4.0, 2.5, 1.0, -1.0, -2.0, 0.0, 2.0, 4.5, 6.0, 9.5];
    state.playlist_rows = vec![
        ClassicTrackRow {
            label: "1. Daft Punk - Veridis Quo".to_string(),
            duration_text: "5:45".to_string(),
            is_current: true,
        },
        ClassicTrackRow {
            label: "2. Boards of Canada - Roygbiv".to_string(),
            duration_text: "2:31".to_string(),
            is_current: false,
        },
    ];

    // 1. Modern Main (normal 275x116)
    let mut main_surf = BgraSurface::new(WINAMP_WIDTH, MAIN_HEIGHT);
    draw_modern_main_window(&mut main_surf, &state);
    assert!(main_surf.pixels.iter().any(|&px| px == colors.chassis));
    assert!(main_surf.pixels.iter().any(|&px| px == colors.well_bg));
    assert!(main_surf.pixels.iter().any(|&px| px == colors.accent));
    assert!(main_surf.pixels.iter().any(|&px| px == colors.accent_alt));
    assert!(main_surf.pixels.iter().any(|&px| px == colors.peak_red));

    // Oscilloscope mode renders cleanly too
    state.vis_mode = ClassicVisMode::Oscilloscope;
    state.oscilloscope = [0.5; 76];
    draw_modern_main_window(&mut main_surf, &state);
    assert!(main_surf.pixels.iter().any(|&px| px == colors.accent_alt));

    // WindowShade mode (275x14)
    state.shade_mode = true;
    let mut shade_surf = BgraSurface::new(WINAMP_WIDTH, SHADE_HEIGHT);
    draw_modern_main_window(&mut shade_surf, &state);
    assert!(shade_surf.pixels.iter().any(|&px| px == colors.accent));

    // 2. Modern EQ (275x116)
    let mut eq_surf = BgraSurface::new(WINAMP_WIDTH, EQ_HEIGHT);
    draw_modern_eq_window(&mut eq_surf, &state);
    assert!(eq_surf.pixels.iter().any(|&px| px == colors.accent_alt));
    assert!(eq_surf.pixels.iter().any(|&px| px == colors.accent));

    // 3. Modern Playlist (275x145)
    let mut pl_surf = BgraSurface::new(WINAMP_WIDTH, PL_HEIGHT);
    draw_modern_playlist_window(&mut pl_surf, &state);
    assert!(pl_surf.pixels.iter().any(|&px| px == colors.selected_bg));
    assert!(pl_surf.pixels.iter().any(|&px| px == colors.well_current));
}

// ---------------------------------------------------------------------------
// 5. PlatformHost Trait Ergonomics Verification
// ---------------------------------------------------------------------------

struct HeadlessHost {
    monitors: Vec<ScreenRect>,
    created: Vec<WindowCreateConfig>,
    presents: usize,
    ghost_active: bool,
    last_title: String,
    queued_events: Vec<HostEvent>,
}

impl PlatformHost for HeadlessHost {
    fn create_windows(&mut self, configs: &[WindowCreateConfig]) -> Result<(), HostError> {
        self.created = configs.to_vec();
        Ok(())
    }

    fn present_dirty_rect(
        &mut self,
        _window: DockWindowId,
        pixels: &[u32],
        surface_w: u32,
        surface_h: u32,
        dirty: DirtyRect,
    ) -> Result<(), HostError> {
        if pixels.len() < (surface_w as usize) * (surface_h as usize) {
            return Err(HostError::new("pixel buffer too small"));
        }
        if !dirty.is_empty() {
            self.presents += 1;
        }
        Ok(())
    }

    fn set_window_region(
        &mut self,
        _window: DockWindowId,
        _rects: Option<&[ScreenRect]>,
    ) -> Result<(), HostError> {
        Ok(())
    }

    fn defer_move_resize(
        &mut self,
        _updates: &[(DockWindowId, ScreenRect, Option<bool>)],
    ) -> Result<(), HostError> {
        Ok(())
    }

    fn show_ghost_outline(&mut self, _spec: &GhostOutlineSpec) -> Result<(), HostError> {
        self.ghost_active = true;
        Ok(())
    }

    fn hide_ghost_outline(&mut self) -> Result<(), HostError> {
        self.ghost_active = false;
        Ok(())
    }

    fn monitor_work_areas(&self) -> Vec<ScreenRect> {
        self.monitors.clone()
    }

    fn set_window_title(&mut self, _window: DockWindowId, title: &str) -> Result<(), HostError> {
        self.last_title = title.to_string();
        Ok(())
    }

    fn run_event_loop<F>(&mut self, mut handler: F) -> Result<(), HostError>
    where
        F: FnMut(&mut Self, HostEvent) -> ControlFlow,
    {
        let events = std::mem::take(&mut self.queued_events);
        for ev in events {
            if handler(self, ev) == ControlFlow::Exit {
                break;
            }
        }
        Ok(())
    }
}

#[test]
fn platform_host_trait_contract_executes_cleanly() {
    let mut host = HeadlessHost {
        monitors: vec![ScreenRect::new(0, 0, 1920, 1080)],
        created: Vec::new(),
        presents: 0,
        ghost_active: false,
        last_title: String::new(),
        queued_events: vec![
            HostEvent::MouseDown {
                window: DockWindowId::Main,
                x: 40,
                y: 90,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
            HostEvent::KeyDown {
                window: DockWindowId::Main,
                key: KeyCode::Space,
                modifiers: Modifiers::default(),
            },
            HostEvent::Tick { dt_ms: 16 },
            HostEvent::WindowClose {
                window: DockWindowId::Main,
            },
        ],
    };

    let layout = DockLayout::default_stacked(100, 100, 100, PL_HEIGHT, 1.0);
    host.create_windows(&[
        WindowCreateConfig {
            id: DockWindowId::Main,
            rect: layout.main.rect,
            visible: true,
            always_on_top: false,
        },
        WindowCreateConfig {
            id: DockWindowId::Eq,
            rect: layout.eq.rect,
            visible: true,
            always_on_top: false,
        },
        WindowCreateConfig {
            id: DockWindowId::Playlist,
            rect: layout.playlist.rect,
            visible: true,
            always_on_top: false,
        },
    ])
    .unwrap();
    assert_eq!(host.created.len(), 3);
    assert_eq!(host.monitor_work_areas().len(), 1);

    let ghost = GhostOutlineSpec::new(
        vec![layout.main.rect],
        "176%",
        GhostOutlineSpec::DEFAULT_ACCENT_RGB,
    );
    host.show_ghost_outline(&ghost).unwrap();
    assert!(host.ghost_active);
    host.hide_ghost_outline().unwrap();
    assert!(!host.ghost_active);

    let mut ticks = 0u32;
    let buf = vec![0u32; 275 * 116];
    host.run_event_loop(|h, ev| match ev {
        HostEvent::Tick { .. } => {
            ticks += 1;
            h.present_dirty_rect(DockWindowId::Main, &buf, 275, 116, DirtyRect::new(24, 43, 76, 16))
                .unwrap();
            h.set_window_title(DockWindowId::Main, "Astoria - Playing").unwrap();
            ControlFlow::Continue
        }
        HostEvent::WindowClose { .. } => ControlFlow::Exit,
        _ => ControlFlow::Continue,
    })
    .unwrap();

    assert_eq!(ticks, 1);
    assert_eq!(host.presents, 1);
    assert_eq!(host.last_title, "Astoria - Playing");
}

#[test]
fn dock_main_cluster_snaps_to_detached_playlist_and_shade_reflows() {
    let mut layout = DockLayout::default_stacked(100, 100, 100, PL_HEIGHT, 1.0);
    // Detach Playlist down to y = 500, and dock EQ to the right of Main
    layout.eq.rect = ScreenRect::new(375, 100, 275, 116);
    layout.playlist.rect = ScreenRect::new(100, 500, 275, 145);

    let monitors = [ScreenRect::new(0, 0, 1920, 1080)];
    // Drag Main+EQ down so Main.bottom lands at 495 (5px above Playlist.y = 500)
    // and Main.x lands at 104 (4px right of Playlist.x = 100)
    let moved = layout.compute_drag_positions(DockWindowId::Main, 4, 279, &monitors, DEFAULT_SNAP_PX);
    assert_eq!(moved.len(), 2);
    layout.apply_positions(&moved);
    assert_eq!(layout.main.rect, ScreenRect::new(100, 384, 275, 116));
    assert_eq!(layout.eq.rect, ScreenRect::new(375, 384, 275, 116));
    assert_eq!(layout.main.rect.bottom(), layout.playlist.rect.y);
    assert_eq!(layout.docked_cluster_from_main().len(), 3);

    // Shading Main shifts Playlist (directly below Main) up by -102px cleanly
    layout.set_window_shaded(DockWindowId::Main, true, 1.0);
    assert_eq!(layout.main.rect.h, SHADE_HEIGHT as i32);
    assert_eq!(layout.main.rect.bottom(), layout.playlist.rect.y);

    // Unshading Main shifts Playlist back down to exact 0px flush seam
    layout.set_window_shaded(DockWindowId::Main, false, 1.0);
    assert_eq!(layout.main.rect.h, MAIN_HEIGHT as i32);
    assert_eq!(layout.main.rect.bottom(), layout.playlist.rect.y);
}

#[test]
fn scale_dirty_rect_downscale_50_upscale_300_and_1x1_edge_cases() {
    let mut src = BgraSurface::new(275, 116);
    for y in 0..116u32 {
        for x in 0..275u32 {
            src.set_pixel(x, y, rgb(((x * 255) / 274) as u8, ((y * 255) / 115) as u8, 120));
        }
    }

    for (dst_w, dst_h) in [(138u32, 58u32), (825u32, 348u32)] {
        let sentinel = 0x1234_5678u32;
        let mut dst = vec![sentinel; (dst_w * dst_h) as usize];
        let src_dirty = DirtyRect::new(100, 30, 50, 20);
        let dst_dirty =
            scale_dirty_rect(&src, src_dirty, &mut dst, dst_w, dst_h, ScaleQuality::Smooth);
        assert!(!dst_dirty.is_empty());

        for y in 0..dst_h {
            for x in 0..dst_w {
                let inside = x >= dst_dirty.x
                    && x < dst_dirty.right()
                    && y >= dst_dirty.y
                    && y < dst_dirty.bottom();
                let got = dst[(y * dst_w + x) as usize];
                if !inside {
                    assert_eq!(got, sentinel);
                } else {
                    let actual = bgra_to_rgba(got);
                    let expected = reference_bilinear_f64(&src, dst_w, dst_h, x, y);
                    for ch in 0..4 {
                        assert!((actual[ch] as i32 - expected[ch] as i32).abs() <= 1);
                    }
                }
            }
        }
    }

    // Degenerate 1x1 -> 3x3 upscale
    let mut tiny = BgraSurface::new(1, 1);
    tiny.set_pixel(0, 0, rgb(0xAA, 0xBB, 0xCC));
    let mut out = vec![0u32; 9];
    let dirty = scale_dirty_rect(&tiny, tiny.bounds(), &mut out, 3, 3, ScaleQuality::Smooth);
    assert_eq!(dirty, DirtyRect::new(0, 0, 3, 3));
    assert!(out.iter().all(|&px| px == rgb(0xAA, 0xBB, 0xCC)));
}

#[test]
fn tooltip_pill_long_text_clips_safely_within_275px() {
    let colors = UiColors::modern();
    let mut surf = BgraSurface::new(WINAMP_WIDTH, MAIN_HEIGHT);
    let long_text = "THIS IS AN EXTREMELY LONG TOOLTIP DESCRIPTION THAT EXCEEDS 275 PIXELS WIDE BY A LARGE MARGIN";
    let pill = draw_tooltip_pill(&mut surf, ScreenRect::new(120, 50, 20, 12), long_text, &colors);
    assert_eq!(pill.x, 0);
    assert_eq!(pill.w, WINAMP_WIDTH as i32);
    assert!(pill.y >= 0 && pill.bottom() <= MAIN_HEIGHT as i32);
    // Border must remain intact on left and right edges
    assert_eq!(surf.get_pixel(0, pill.y as u32), colors.accent);
    assert_eq!(surf.get_pixel(WINAMP_WIDTH - 1, pill.y as u32), colors.accent);
}
