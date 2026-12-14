use jiff::civil;

use eipscanne_rs::cip::types::CipDateAndTime;

#[test]
fn test_date_and_time_from_civil() {
    // SNN 4D43_0404_A178 as Safety Designer shows it
    let safety_network_number: CipDateAndTime = civil::date(2026, 2, 25)
        .at(18, 43, 32, 344_000_000)
        .try_into()
        .unwrap();
    assert_eq!(
        safety_network_number,
        CipDateAndTime {
            time_of_day: 0x0404_A178,
            date: 0x4D43,
        }
    );

    let configuration_time_stamp: CipDateAndTime = civil::date(2026, 12, 10)
        .at(21, 6, 50, 170_000_000)
        .try_into()
        .unwrap();
    assert_eq!(
        configuration_time_stamp,
        CipDateAndTime {
            time_of_day: 76_010_170,
            date: 20_067,
        }
    );
}

#[test]
fn test_date_and_time_out_of_range() {
    let before_epoch = civil::date(1971, 12, 31).at(0, 0, 0, 0);
    assert!(CipDateAndTime::try_from(before_epoch).is_err());

    let past_last_day = civil::date(2151, 6, 7).at(0, 0, 0, 0);
    assert!(CipDateAndTime::try_from(past_last_day).is_err());
}
