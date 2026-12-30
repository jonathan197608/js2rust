//! 敌意输入：容器解析器**不许 panic**，只许报 `Err`。
//!
//! 容器是从磁盘/网络来的字节（`include_bytes!` 进来也一样），被截断、被改一位、被塞垃圾
//! 都是可能的。这里的做法：拿一份合法容器，逐个前缀截断 + 按固定种子改若干字节，全部
//! `catch_unwind` 走一遍；只要出现 panic 就算失败（`Bundle::parse` 的契约是「错也错得明白」，
//! 不是「炸给调用方看」）。

use js2rust_bridge::bundle::{self, Bundle, EntryData};

fn container() -> Vec<u8> {
    let sources = vec![
        (
            "js/a.js".to_string(),
            "export function one(){ return 1; }\n".to_string(),
        ),
        (
            "routes/b.js".to_string(),
            "import { one } from \"../js/a.js\";\nexport function two(){ return one() + 1; }\n"
                .to_string(),
        ),
    ];
    let compiled = js2rust_bridge::compile::compile_sources_with_aliases(
        &sources,
        &[("Alias".into(), "js/a.js".into())],
        true,
        true,
    )
    .expect("编译");
    let entries: Vec<EntryData> = compiled
        .into_iter()
        .map(|(name, qbc)| EntryData {
            name,
            qbc,
            exports: Vec::new(),
        })
        .collect();
    bundle::write(&entries, 1)
}

fn parses_without_panic(bytes: &[u8]) -> bool {
    std::panic::catch_unwind(|| Bundle::parse(bytes)).is_ok()
}

#[test]
fn every_prefix_survives_parsing() {
    let bytes = container();
    for len in 0..=bytes.len() {
        assert!(
            parses_without_panic(&bytes[..len]),
            "截断到 {len} 字节时 panic（应报 Err）"
        );
    }
}

#[test]
fn single_byte_mutations_survive_parsing() {
    let bytes = container();
    for offset in 0..bytes.len() {
        for delta in [0x01u8, 0x80, 0xff] {
            let mut mutated = bytes.clone();
            mutated[offset] ^= delta;
            assert!(
                parses_without_panic(&mutated),
                "第 {offset} 字节异或 {delta:#04x} 时 panic（应报 Err）"
            );
        }
    }
}

#[test]
fn garbage_and_oversized_fields_survive_parsing() {
    // 全 0、全 0xff、以及合法容器尾巴上接垃圾
    assert!(parses_without_panic(&vec![0u8; 4096]));
    assert!(parses_without_panic(&vec![0xffu8; 4096]));
    let mut trailing = container();
    trailing.extend_from_slice(&[0xab; 64]);
    assert!(parses_without_panic(&trailing));

    // 长度字段被改成极大值：不能因此分配几十 GB（`Cursor::count` 会先算剩余够不够）
    let bytes = container();
    let mut inflated = bytes.clone();
    for byte in inflated.iter_mut().take(64) {
        *byte = 0xff;
    }
    assert!(parses_without_panic(&inflated));
}
