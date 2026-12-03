//! Protocol / packet serialization tests.
//!
//! Every assertion pins a byte layout that was traced in the vendor binaries, so a
//! future change to a codec fails here instead of on hardware.

use msi_hw::gate::{Gated, Mode};
use msi_hw::{
    battery, fan, keyboard, power, profile, regs, telemetry, transport::MockBus, Abi, EcBus,
};

fn bus() -> MockBus {
    MockBus::new(Abi::V3)
}

#[test]
fn saved_msi_fan_baseline_restores_only_fitted_channels_before_auto() {
    let mut bus = bus();
    let mut ec_response = vec![0; 29];
    ec_response[1..7].copy_from_slice(b"TESTEC");
    bus.blocks.insert((regs::Method::GetEc as u8, 0), ec_response);
    bus.write_ec(regs::ec::FAN_CURVE_ENABLE, 0x94).unwrap();
    bus.write_ec(regs::ec::COOLER_BOOST, 0x85).unwrap();
    bus.log.clear();
    let mut hw = msi_hw::Hardware::new(bus, Mode::DryRun);
    let saved = msi_hw::scenario::SavedFanBaseline::parse("TESTEC", "11;25;40;60;70;100;0;0;0;0;0;0").unwrap();
    let preview = hw.restore_msi_fan_baseline(&saved, 1).unwrap();
    assert_eq!(preview.actions.len(), 3);
    assert!(hw.bus_mut().ec_writes().is_empty());

    hw.set_mode(Mode::Apply);
    assert!(hw.restore_msi_fan_baseline(&saved, 2).is_err());
    assert!(hw.bus_mut().ec_writes().is_empty());
    let report = hw.restore_msi_fan_baseline(&saved, 1).unwrap();
    assert_eq!(report.verified, Some(true));
    assert!(matches!(report.actions[1], msi_hw::gate::Action::SetFan { index: 1, .. }));
    assert_eq!(hw.bus_mut().ec_writes(), vec![(regs::ec::COOLER_BOOST, 5), (regs::ec::FAN_CURVE_ENABLE, 0x14)]);
    assert_eq!(hw.bus_mut().fan_writes().len(), 1);
    assert_eq!(&hw.bus_mut().fan_writes()[0].1[1..7], &[11, 25, 40, 60, 70, 100]);
    let log = &hw.bus_mut().log;
    let mode_write = log.iter().position(|(method, param, _)| {
        *method == regs::Method::SetData as u8 && *param == regs::ec::FAN_CURVE_ENABLE
    }).unwrap();
    assert_eq!((log[mode_write - 1].0, log[mode_write - 1].1), (regs::Method::GetAp as u8, 1));
    assert_eq!(log[mode_write - 2].0, regs::Method::SetFan as u8);

    let wrong = msi_hw::scenario::SavedFanBaseline::parse("OTHER", "11;25;40;60;70;100;11;25;40;60;70;100").unwrap();
    assert!(hw.restore_msi_fan_baseline(&wrong, 1).is_err());
    assert_eq!(hw.bus_mut().fan_writes().len(), 1);
}
#[test]
fn webcam_uses_the_msi_support_bit_and_preserves_other_device_bits() {
    let mut bus = bus();
    let field = (regs::Method::GetDevice as u8, 1);
    bus.blocks.insert(field, vec![0xA1, 0x02, 0, 0, 0, 0]);
    let mut hw = msi_hw::Hardware::new(bus, Mode::DryRun);
    assert_eq!(hw.webcam_state().unwrap(), Some(false));
    assert!(!hw.set_webcam(true).unwrap().applied);
    assert!(hw.bus_mut().ec_writes().is_empty());

    hw.set_mode(Mode::Apply);
    assert_eq!(hw.set_webcam(true).unwrap().verified, Some(true));
    assert_eq!(hw.bus_mut().ec_writes(), vec![(regs::ec::WEBCAM, 0xA3)]);
    assert_eq!(hw.set_webcam(false).unwrap().verified, Some(true));
    assert_eq!(hw.bus_mut().ec_writes()[1], (regs::ec::WEBCAM, 0xA1));
    hw.bus_mut().blocks.get_mut(&field).unwrap()[1] = 0;
    assert_eq!(hw.webcam_state().unwrap(), None);
    assert!(hw.set_webcam(true).is_err());
    assert_eq!(hw.bus_mut().ec_writes().len(), 2);
}

#[test]
fn msi_battery_modes_preserve_the_existing_high_bit() {
    use battery::ChargePreset;

    for (preset, percent) in [
        (ChargePreset::Mobility, 100),
        (ChargePreset::Balanced, 80),
        (ChargePreset::Battery, 60),
    ] {
        for high_bit in [0, 0x80] {
            let mut bus = bus();
            bus.ec.insert(regs::ec::CHARGE_LIMIT, high_bit | 70);
            let mut hw = msi_hw::Hardware::new(bus, Mode::DryRun);
            let preview = hw.set_charge_preset(preset).unwrap();
            assert!(!preview.applied);
            assert_eq!(hw.bus_mut().ec[&regs::ec::CHARGE_LIMIT], high_bit | 70);

            hw.set_mode(Mode::Apply);
            let applied = hw.set_charge_preset(preset).unwrap();
            assert_eq!(applied.verified, Some(true));
            assert_eq!(hw.bus_mut().ec[&regs::ec::CHARGE_LIMIT], high_bit | percent);
        }
    }
}

#[test]
fn profile_codes_match_the_traced_ec_encoding() {
    assert_eq!(profile::Profile::Comfort.code(), 0);
    assert_eq!(profile::Profile::Green.code(), 1);
    assert_eq!(profile::Profile::Eco.code(), 2);
    assert_eq!(profile::Profile::User.code(), 3);
    assert_eq!(profile::Profile::Sport.code(), 4);
    assert_eq!(profile::Profile::PowerSurge.code(), 5);
    assert_eq!(profile::Profile::Manual.code(), 6);
}

#[test]
fn msi_scenario_shift_ordinals_translate_to_ec_codes() {
    for (ordinal, byte) in [0xC4, 0xC0, 0xC1, 0xC2, 0xC3, 0xC5, 0xC6].into_iter().enumerate() {
        assert_eq!(profile::Profile::from_msi_shift_type(ordinal as u32).unwrap().to_ec(), byte);
    }
    assert!(profile::Profile::from_msi_shift_type(u32::MAX).is_none());
}

#[test]
fn profile_ec_encoding_is_0xc0_or_code() {
    for p in profile::Profile::ALL {
        assert_eq!(p.to_ec(), 0xC0 | p.code());
        assert_eq!(profile::Profile::from_ec(p.to_ec()), Some(p));
    }
}

#[test]
fn profile_encode_keeps_capability_bits() {
    // 0xC0: capable + active. Encoding Sport must keep both bits.
    assert_eq!(profile::encode(profile::Profile::Sport, 0xC0), 0xC4);
    // 0x40: capable only, not active — the original never clears bit7 here.
    assert_eq!(profile::encode(profile::Profile::Green, 0x40), 0x41);
    // 0x00: platform without shift support keeps bit7 clear.
    assert_eq!(profile::encode(profile::Profile::Eco, 0x00), 0x02);
}

#[test]
fn profile_write_is_read_modify_write_on_0xd2() {
    let mut b = bus();
    let written = profile::write(&mut b, profile::Profile::Sport).unwrap();
    assert_eq!(written, 0xC4);
    assert_eq!(*b.ec.get(&regs::ec::SHIFT_MODE).unwrap(), 0xC4);
    // The read has to happen before the write.
    let idx_write = b
        .log
        .iter()
        .position(|(m, _, _)| *m == regs::Method::SetData as u8)
        .unwrap();
    assert!(idx_write > 0, "a Set_Data must be preceded by a read");
}

#[test]
fn cooler_boost_preserves_low_bits() {
    let mut b = bus();
    b.ec.insert(regs::ec::COOLER_BOOST, 0b0101_0011);
    b.blocks.insert(
        (regs::Method::GetThermal as u8, 3),
        vec![0b0101_0011, 0, 0, 0, 0, 0, 0],
    );
    let on = fan::set_cooler_boost(&mut b, true).unwrap();
    assert_eq!(on, 0b1101_0011);
    let off = fan::set_cooler_boost(&mut b, false).unwrap();
    assert_eq!(off, 0b0101_0011);
}

#[test]
fn fan_curve_lands_in_bytes_1_to_6_and_enables_custom_curve() {
    let mut b = bus();
    let points = [10u8, 20, 30, 40, 50, 60];
    fan::write_curve(&mut b, 1, &points).unwrap();

    let fan_writes = b.fan_writes();
    assert_eq!(fan_writes.len(), 1);
    let (index, block) = &fan_writes[0];
    assert_eq!(*index, 1);
    assert_eq!(block.len(), 8);
    // bytes 1..=6 replaced, bytes 0 and 7 preserved from the read
    assert_eq!(&block[1..7], &points);
    assert_eq!(block[0], 0);
    assert_eq!(block[7], 0);

    // EC 0xD4 bit 7 set
    assert_eq!(*b.ec.get(&regs::ec::FAN_CURVE_ENABLE).unwrap(), 0x80);
}

#[test]
fn fan_curve_refuses_unverified_write_indices() {
    let mut b = bus();
    for index in [0, 3] {
        assert!(fan::write_curve(&mut b, index, &[60; 6]).is_err());
    }
    assert!(b.log.is_empty());
}

#[test]
fn power_limits_reject_unrepresentable_and_inverted_pairs_before_writing() {
    let mut b = bus();
    assert!(power::write_limits(&mut b, 256, 300, 400).is_err());
    assert!(power::write_limits(&mut b, 90, 30, 250).is_err());
    assert!(b.ec_writes().is_empty());
}

#[test]
fn wmi_handshake_validates_flag_length_and_minimum_abi() {
    use msi_hw::{wire::wmi_version, Error};

    assert_eq!(wmi_version(&[1, 2, 7]).unwrap(), (2, 7));
    assert_eq!(wmi_version(&[1, 3, 0]).unwrap(), (3, 0));
    assert!(matches!(wmi_version(&[0, 3, 0]), Err(Error::MethodFailed { .. })));
    assert!(matches!(wmi_version(&[1, 3]), Err(Error::ShortBlock { .. })));
    assert!(matches!(wmi_version(&[1, 1, 0]), Err(Error::LegacyAbiRequired)));
}

#[test]
fn fan_curve_rejects_out_of_range_duty() {
    let mut b = bus();
    let points = [10u8, 20, 30, 40, 50, 101];
    let err = fan::write_curve(&mut b, 1, &points).unwrap_err();
    assert!(matches!(err, msi_hw::Error::Rejected(_)));
    assert!(b.fan_writes().is_empty());
}

#[test]
fn auto_curve_clears_bit7_only() {
    let mut b = bus();
    b.ec.insert(regs::ec::FAN_CURVE_ENABLE, 0b1000_0001);
    let v = fan::restore_auto_curve(&mut b).unwrap();
    assert_eq!(v, 0b0000_0001);
}

#[test]
fn power_limits_use_the_safe_ordering() {
    let mut b = bus();
    let seq = power::write_limits(&mut b, 55, 65, 250).unwrap();
    assert_eq!(
        seq,
        vec![
            (regs::ec::PL1, 45), // intermediate must not raise the current PL1
            (regs::ec::PL2, 65),
            (regs::ec::PL1, 55),
        ]
    );
    // With a target below the intermediate value the intermediate is the target.
    let mut b2 = bus();
    let seq2 = power::write_limits(&mut b2, 30, 40, 250).unwrap();
    assert_eq!(seq2, vec![(regs::ec::PL1, 30), (regs::ec::PL2, 40), (regs::ec::PL1, 30)]);
}

#[test]
fn power_limits_are_bounded() {
    let mut b = bus();
    assert!(matches!(
        power::write_limits(&mut b, 4, 60, 250),
        Err(msi_hw::Error::Rejected(_))
    ));
    assert!(matches!(
        power::write_limits(&mut b, 60, 251, 250),
        Err(msi_hw::Error::Rejected(_))
    ));
    assert!(b.ec_writes().is_empty());
}

#[test]
fn dynamic_boost_sets_the_enable_bit() {
    let mut b = bus();
    let v = power::set_dynamic_boost(&mut b, 25).unwrap();
    assert_eq!(v, 25 | 0x80);
    assert!(matches!(
        power::set_dynamic_boost(&mut b, 31),
        Err(msi_hw::Error::Rejected(_))
    ));
}

#[test]
fn thermal_target_bounds() {
    let mut b = bus();
    assert_eq!(power::set_thermal_target(&mut b, 87).unwrap(), 87);
    assert!(matches!(
        power::set_thermal_target(&mut b, 59),
        Err(msi_hw::Error::Rejected(_))
    ));
    assert!(matches!(
        power::set_thermal_target(&mut b, 101),
        Err(msi_hw::Error::Rejected(_))
    ));
}

#[test]
fn charge_limit_encoding_matches_the_calibration_tool() {
    // 0x64 = 100 %, 0x50 = 80 %, 0x3C = 60 % (as logged by MSIBatteryCalibration)
    assert_eq!(battery::encode(100, false), 0x64);
    assert_eq!(battery::encode(80, true), 0xD0);
    assert_eq!(battery::encode(60, true), 0xBC);
    assert_eq!(battery::ChargeLimit::parse(0xD0).percent, 80);
    assert!(battery::ChargeLimit::parse(0xD0).enabled);
    assert!(!battery::ChargeLimit::parse(0x64).enabled);
}

#[test]
fn charge_limit_bounds() {
    let mut b = bus();
    assert!(matches!(
        battery::write(&mut b, 49, true),
        Err(msi_hw::Error::Rejected(_))
    ));
    assert!(matches!(
        battery::write(&mut b, 101, true),
        Err(msi_hw::Error::Rejected(_))
    ));
    assert_eq!(battery::write(&mut b, 80, true).unwrap(), 0xD0);
}

#[test]
fn keyboard_backlight_encoding() {
    assert_eq!(keyboard::encode(0, false), 0x00);
    assert_eq!(keyboard::encode(100, true), 0xE4);
    assert_eq!(keyboard::Backlight::parse(0xE4).level, 100);
    assert!(keyboard::Backlight::parse(0xE4).enabled);
    let mut b = bus();
    assert!(matches!(
        keyboard::write(&mut b, 101, true),
        Err(msi_hw::Error::Rejected(_))
    ));
}

#[test]
fn dry_run_never_writes() {
    let mut b = bus();
    let before = b.ec.clone();
    {
        let mut g = Gated::new(&mut b, Mode::DryRun);
        profile::write(&mut g, profile::Profile::Sport).unwrap();
        power::write_limits(&mut g, 60, 80, 250).unwrap();
        battery::write(&mut g, 80, true).unwrap();
        assert_eq!(g.suppressed(), 5);
        assert_eq!(g.actions().len(), 5);
    }
    assert_eq!(b.ec, before, "dry run must not modify the EC");
    assert!(b.ec_writes().is_empty());
}

#[test]
fn apply_mode_writes_through() {
    let mut b = bus();
    {
        let mut g = Gated::new(&mut b, Mode::Apply);
        profile::write(&mut g, profile::Profile::Eco).unwrap();
        assert_eq!(g.suppressed(), 0);
    }
    assert_eq!(*b.ec.get(&regs::ec::SHIFT_MODE).unwrap(), 0xC2);
}

#[test]
fn snapshot_reads_without_writing() {
    let mut b = bus();
    let snap = telemetry::snapshot(&mut b).unwrap();
    assert_eq!(snap.abi, Abi::V3);
    assert_eq!(snap.fans.len(), 4);
    assert!(b.ec_writes().is_empty());
}

#[test]
fn probe_is_read_only() {
    let mut b = bus();
    let out = telemetry::probe(&mut b);
    assert!(!out.is_empty());
    assert!(b.ec_writes().is_empty());
}

#[test]
fn fan_table_parses_the_shipped_format() {
    let text = "\
GT76 Titan DT 9SG:4
Titan GT77HX 13VI:4
GS66 Stealth 12UG:3
Thin GF63 12UC:1
# comment
broken line
";
    let t = fan::FanTable::parse(text);
    assert_eq!(t.len(), 4);
    assert_eq!(t.fan_count("Titan GT77HX 13VI"), Some(4));
    assert_eq!(t.fan_count("titan gt77hx 13vi"), Some(4));
    assert_eq!(t.fan_count("GS66 Stealth 12UG"), Some(3));
    assert_eq!(t.fan_count("Nothing"), None);
}

#[test]
fn whisper_list_parses() {
    let list = msi_hw::capability::parse_whisper_list("15G,17N, 157,Titan 18 HX A2WJ,");
    assert_eq!(list.len(), 4);
    assert_eq!(list[2], "157");
}

#[test]
fn abi_gating_rejects_legacy() {
    let mut b = MockBus::new(Abi::Legacy);
    assert!(matches!(
        profile::require_abi(&b),
        Err(msi_hw::Error::LegacyAbiRequired)
    ));
    let _ = b.call_bare(regs::Method::GetWmi);
}

// ---------------------------------------------------------------------------
// Wire encoding (protocol/packet serialization)
// ---------------------------------------------------------------------------

#[test]
fn set_data_wire_layout() {
    use msi_hw::wire::{build, PACKAGE32};
    let (buf, big) = build(regs::Method::SetData, regs::ec::CHARGE_LIMIT, &[0xD0], 1);
    assert!(!big);
    assert_eq!(buf.len(), PACKAGE32);
    assert_eq!(buf[0], 0xD7, "byte 0 is the EC address");
    assert_eq!(buf[1], 0xD0, "byte 1 is the value");
    assert!(buf[2..].iter().all(|b| *b == 0), "the rest is zero padding");
}

#[test]
fn get_temperature_wire_uses_param_index() {
    use msi_hw::wire::build;
    let (buf, big) = build(regs::Method::GetTemperature, 1, &[0u8; 8], 8);
    assert!(!big);
    assert_eq!(buf[0], 1);
    assert_eq!(buf.len(), 32);
}

#[test]
fn sixty_four_byte_method_needs_package64() {
    use msi_hw::wire::{build, needs_package64, PACKAGE64};
    assert!(needs_package64(regs::Method::Get64Byte, 64));
    assert!(needs_package64(regs::Method::SetPackage, 32));
    let (buf, big) = build(regs::Method::Get64Byte, 0, &[0u8; 64], 64);
    assert!(big);
    assert_eq!(buf.len(), PACKAGE64);
}

#[test]
fn reply_flag_is_checked() {
    use msi_hw::wire::split_reply;
    let ok = split_reply(regs::Method::GetData, &[1, 0xC0, 0x11]).unwrap();
    assert_eq!(ok, vec![0xC0, 0x11]);
    let err = split_reply(regs::Method::GetData, &[0, 0, 0]).unwrap_err();
    assert!(matches!(err, msi_hw::Error::MethodFailed { flag: 0, .. }));
    let short = split_reply(regs::Method::GetData, &[]).unwrap_err();
    assert!(matches!(short, msi_hw::Error::ShortBlock { .. }));
}

#[test]
fn addressed_methods_ignore_the_param_index() {
    use msi_hw::regs::Method;
    for abi in [Abi::V2, Abi::V3] {
        // EC address 0xD2 is far past the end of any per-param table.
        assert_eq!(Method::SetData.payload_len(abi, 0xD2), Some(1));
        assert_eq!(Method::GetData.payload_len(abi, 0x98), Some(1));
        assert_eq!(Method::GetByte.payload_len(abi, 0xFF), Some(1));
        assert_eq!(Method::Get64Byte.payload_len(abi, 0x10), Some(64));
        assert_eq!(Method::Get5Byte.payload_len(abi, 9), Some(5));
    }
}

#[test]
fn indexed_methods_match_the_traced_tables() {
    use msi_hw::regs::Method;
    // V2 DataLength table, verbatim from WmiAcpiLib2.cs
    assert_eq!(Method::GetTemperature.payload_len(Abi::V2, 0), Some(3));
    assert_eq!(Method::GetTemperature.payload_len(Abi::V2, 2), Some(8));
    assert_eq!(Method::GetThermal.payload_len(Abi::V2, 0), Some(2));
    assert_eq!(Method::GetThermal.payload_len(Abi::V2, 3), Some(7));
    assert_eq!(Method::GetFan.payload_len(Abi::V2, 3), Some(8));
    assert_eq!(Method::GetAp.payload_len(Abi::V2, 0), Some(6));
    assert_eq!(Method::GetAp.payload_len(Abi::V2, 1), Some(3));
    assert_eq!(Method::GetDevice.payload_len(Abi::V2, 1), Some(6));
    assert_eq!(Method::GetBios.payload_len(Abi::V2, 2), Some(4));
    assert_eq!(Method::GetSmbus.payload_len(Abi::V2, 5), Some(3));
    assert_eq!(Method::GetAp.payload_len(Abi::V2, 9), None, "out of range");
}

#[test]
fn v2_abi_drives_the_same_codecs() {
    let mut b = MockBus::new(Abi::V2);
    let s = profile::write(&mut b, profile::Profile::PowerSurge).unwrap();
    assert_eq!(s, 0xC5);
    let _ = power::write_limits(&mut b, 55, 75, 250).unwrap();
    battery::write(&mut b, 60, true).unwrap();
    let snap = telemetry::snapshot(&mut b).unwrap();
    assert_eq!(snap.abi, Abi::V2);
    assert_eq!(snap.charge.percent, 60);
}

// ---------------------------------------------------------------------------
// Telemetry decoding (API_NB_Monitor/PerformanceMonitor.cs)
// ---------------------------------------------------------------------------

#[test]
fn fan_tach_conversion_matches_the_vendor_formula() {
    // RPM = 60_000_000 / ((hi<<8 | lo) * 2 * 62.5) = 480_000 / count
    assert_eq!(telemetry::tach_to_rpm(0, 0), None, "no tach signal");
    assert_eq!(telemetry::tach_to_rpm(0xFF, 0xFF), None);
    assert_eq!(telemetry::tach_to_rpm(0, 0xC8), Some(2400)); // count 200
    assert_eq!(telemetry::tach_to_rpm(1, 0x0B), Some(1797)); // count 267
    assert_eq!(telemetry::tach_to_rpm(0x0B, 0xB8), Some(160)); // count 3000
    // high byte is the *first* byte of the pair
    assert_ne!(
        telemetry::tach_to_rpm(1, 0),
        telemetry::tach_to_rpm(0, 1),
        "byte order must matter"
    );
}

#[test]
fn fan_snapshot_uses_one_tach_read_and_honors_the_selected_count() {
    let mut b = bus();
    let snapshot = telemetry::snapshot_with_fans(&mut b, 1).unwrap();
    assert_eq!(snapshot.fan_presence.count, 2);
    assert_eq!(snapshot.fan_rpm, vec![Some(2400)]);
    assert_eq!(b.log.iter().filter(|(method, param, _)| *method == regs::Method::GetFan as u8 && *param == 0).count(), 1);
}

#[test]
fn firmware_string_offsets_exclude_the_already_removed_reply_flag() {
    let mut b = bus();
    let mut bytes = vec![0; 29];
    bytes[1..7].copy_from_slice(b"E12345");
    b.blocks.insert((regs::Method::GetEc as u8, 0), bytes);
    assert_eq!(telemetry::read_ec_string(&mut b).unwrap(), "E12345");
}

#[test]
fn demo_writes_are_visible_through_the_normal_read_back_blocks() {
    let mut hw = msi_hw::Hardware::new(bus(), Mode::Apply);
    assert_eq!(hw.set_profile(profile::Profile::Sport).unwrap().verified, Some(true));
    assert_eq!(hw.set_fan_curve(1, &[55; 6]).unwrap().verified, Some(true));
    assert_eq!(hw.restore_auto_curve().unwrap().verified, Some(true));
    assert_eq!(hw.set_dynamic_boost(20).unwrap().verified, Some(true));
    assert_eq!(hw.set_thermal_target(85).unwrap().verified, Some(true));
}

#[test]
fn fan_tach_reads_four_big_endian_pairs() {
    let mut b = bus();
    b.blocks.insert(
        (regs::Method::GetFan as u8, 0),
        vec![0x00, 0xC8, 0x01, 0x0B, 0x01, 0x90, 0x00, 0x00],
    );
    let all = telemetry::read_fan_tach(&mut b, 4).unwrap();
    assert_eq!(all, vec![Some(2400), Some(1797), Some(1200), None]);
    // With two fans the vendor never looks at bytes 4..8.
    let two = telemetry::read_fan_tach(&mut b, 2).unwrap();
    assert_eq!(two, vec![Some(2400), Some(1797)]);
}

#[test]
fn temperatures_decode_and_map_sentinels() {
    let mut b = bus();
    b.blocks
        .insert((regs::Method::GetTemperature as u8, 0), vec![65, 58, 0]);
    let t = telemetry::read_temperatures(&mut b).unwrap();
    assert_eq!(t.cpu_c, Some(65));
    assert_eq!(t.gpu_c, Some(58));

    let mut b2 = bus();
    b2.blocks
        .insert((regs::Method::GetTemperature as u8, 0), vec![0, 255, 0]);
    let t2 = telemetry::read_temperatures(&mut b2).unwrap();
    assert_eq!(t2.cpu_c, None, "0 means no sensor");
    assert_eq!(t2.gpu_c, None, "255 means no sensor");
}

#[test]
fn curve_temperatures_use_bytes_0_3_4_5_6_7() {
    let mut b = bus();
    b.blocks.insert(
        (regs::Method::GetTemperature as u8, 1),
        vec![40, 0xAA, 0xBB, 50, 60, 70, 80, 90],
    );
    let cpu = telemetry::read_curve_temps(&mut b, 1).unwrap();
    assert_eq!(cpu, [40, 50, 60, 70, 80, 90], "bytes 1 and 2 are skipped");
    assert!(telemetry::read_curve_temps(&mut b, 0).is_err());
    assert!(telemetry::read_curve_temps(&mut b, 3).is_err());
}

#[test]
fn snapshot_carries_temperatures_and_rpm() {
    let mut b = bus();
    let snap = telemetry::snapshot(&mut b).unwrap();
    assert_eq!(snap.temps.cpu_c, Some(65));
    assert_eq!(snap.fan_rpm.first().copied().flatten(), Some(2400));
    assert_eq!(snap.cpu_curve_temps[0], 40);
    assert_eq!(snap.gpu_curve_temps[0], 45);
    assert!(b.ec_writes().is_empty());
}

// ---------------------------------------------------------------------------
// GPU / display path
// ---------------------------------------------------------------------------

#[test]
fn discrete_request_preserves_the_upper_bits() {
    use msi_hw::gpu;
    // (old & 0xFC) | 0x01 — bits 2..7 preserved, bit 1 cleared, bit 0 set.
    assert_eq!(gpu::encode_discrete_request(0x00), 0x01);
    assert_eq!(gpu::encode_discrete_request(0xFE), 0xFD);
    assert_eq!(gpu::encode_discrete_request(0x03), 0x01);
    assert_eq!(gpu::encode_discrete_request(0x40), 0x41);
}

#[test]
fn gpu_state_decodes_the_vendor_bits() {
    use msi_hw::gpu;
    let mut b = bus();
    b.ec.insert(regs::ec::SETTINGS_BLOCK_2, 0x00);
    let st = gpu::read(&mut b).unwrap();
    assert!(st.vga_type(), "mock device block has bit 6 set");
    assert!(!st.switch_pending());

    let mut b2 = bus();
    b2.blocks
        .insert((regs::Method::GetAp as u8, 0), vec![0, 0x02, 0xC0, 0xE4, 0, 0]);
    b2.blocks
        .insert((regs::Method::GetDevice as u8, 1), vec![0x00, 0, 0, 0, 0, 0]);
    let st2 = gpu::read(&mut b2).unwrap();
    assert!(!st2.vga_type());
    assert!(st2.switch_pending());
}

#[test]
fn discrete_request_is_a_single_byte_read_modify_write() {
    use msi_hw::gpu;
    use msi_hw::gate::{Gated, Mode};
    let mut b = bus();
    b.ec.insert(regs::ec::SETTINGS_BLOCK_2, 0xA0);
    b.blocks.get_mut(&(regs::Method::GetAp as u8, 0)).unwrap()[1] = 0x40;
    {
        let mut g = Gated::new(&mut b, Mode::Apply);
        let v = gpu::request_discrete(&mut g).unwrap();
        assert_eq!(v, 0x41);
    }
    assert_eq!(b.ec_writes(), vec![(regs::ec::SETTINGS_BLOCK_2, 0x41)]);
}

#[test]
fn discrete_request_requires_the_firmware_capability_bit() {
    let mut b = bus();
    b.blocks.get_mut(&(regs::Method::GetDevice as u8, 1)).unwrap()[1] = 0;
    assert!(msi_hw::gpu::request_discrete(&mut b).is_err());
    assert!(b.ec_writes().is_empty());
}

#[test]
fn package_choice_follows_the_call_site_buffer_not_the_table() {
    use msi_hw::wire::{build, method_name, PACKAGE32, PACKAGE64};
    // Get_Thermal declares 58 bytes on V3, but every call site passes 7 → Package_32.
    assert_eq!(
        regs::Method::GetThermal.payload_len(Abi::V3, 3),
        Some(58),
        "the V3 table entry"
    );
    let (buf, big) = build(regs::Method::GetThermal, 3, &[0u8; 7], 7);
    assert!(!big, "a 7-byte call must stay in Package_32");
    assert_eq!(method_name(Abi::V3, regs::Method::GetThermal), "Get_Thermal_64");
    assert_eq!(method_name(Abi::V2, regs::Method::GetThermal), "Get_Thermal");
    assert_eq!(buf.len(), PACKAGE32);
    assert_eq!(buf[0], 3);

    // 32 payload bytes no longer fit next to the parameter byte.
    let (buf, big) = build(regs::Method::GetBios, 0, &[0u8; 32], 32);
    assert!(big);
    assert_eq!(buf.len(), PACKAGE64);
}

#[test]
fn package_methods_have_no_parameter_prefix() {
    use msi_hw::wire::build;
    // InvokeWmiSet copies 16 bytes at offset 0 for *Package* methods.
    let payload = [0xABu8; 16];
    let (buf, big) = build(regs::Method::SetPackage, 0x55, &payload, 16);
    assert!(!big);
    assert_eq!(buf.len(), 16);
    assert_eq!(buf, payload, "no param byte, payload starts at 0");
}

#[test]
fn fan_presence_is_measured_not_assumed() {
    use msi_hw::telemetry::FanPresence;

    // One spinning fan, three empty slots: what a single-fan laptop reports.
    let one = FanPresence::from_block(&[0x01, 0x90, 0, 0, 0, 0, 0, 0]);
    assert_eq!(one.count, 1, "one slot carries a counter");
    assert_eq!(one.indices().collect::<Vec<_>>(), vec![0]);

    // Two fans.
    let two = FanPresence::from_block(&[0x01, 0x90, 0x00, 0xC8, 0, 0, 0, 0]);
    assert_eq!(two.count, 2);

    // All four populated.
    let four = FanPresence::from_block(&[1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(four.count, 4);

    // A slot reading 0xFFFF means "no device", not a 65535 count.
    let saturated = FanPresence::from_block(&[0xFF, 0xFF, 0x01, 0x90, 0xFF, 0xFF, 0xFF, 0xFF]);
    assert_eq!(saturated.count, 1);
    assert_eq!(saturated.indices().collect::<Vec<_>>(), vec![1]);

    // An empty block must not panic and must report zero, never a guess.
    assert_eq!(FanPresence::from_block(&[]).count, 0);
}
