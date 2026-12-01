//! Byte-identical port of github.com/d2lang/brotli v0.2.0 `EncodeFast`.
//! Quality 1, 18-bit window, two-pass fragment encoder only.

const WINDOW_BITS: i32 = 18;
const BLOCK_LIMIT: u64 = 1 << 18;
const TWO_PASS_BLOCK: u64 = 1 << 17;
const MAX_HASH_TABLE_SIZE: u64 = 1 << 17;
const HASH_MUL32: u64 = 0x1E35A7BD;
const MAX_DISTANCE: i32 = 262128;
const INPUT_MARGIN: u64 = 16;
const NUM_COMMAND_SYMBOLS: usize = 704;
const CODE_LENGTH_CODES: usize = 18;
const REPEAT_PREVIOUS_CODE_LENGTH: u8 = 16;
const REPEAT_ZERO_CODE_LENGTH: u8 = 17;
const INITIAL_REPEATED_CODE_LENGTH: u8 = 8;
const MIN_RATIO: f64 = 0.98;
const SAMPLE_RATE: u64 = 43;

const K_CODE_LENGTH_DEPTH: [u8; 18] = [4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 5, 5, 0, 4, 4];
const K_CODE_LENGTH_BITS: [u32; 18] = [0, 8, 4, 12, 2, 10, 6, 14, 1, 9, 5, 13, 3, 15, 31, 0, 11, 7];

const HUFFMAN_GAPS: [usize; 6] = [132, 57, 23, 10, 4, 1];
const REVERSE_BITS_LUT: [u32; 16] = [
    0x00, 0x08, 0x04, 0x0C, 0x02, 0x0A, 0x06, 0x0E, 0x01, 0x09, 0x05, 0x0D, 0x03, 0x0B, 0x07, 0x0F,
];

const CODE_LENGTH_ORDER: [u8; 18] = [1, 2, 3, 4, 0, 5, 17, 6, 16, 7, 8, 9, 10, 11, 12, 13, 14, 15];
const HUFFMAN_BIT_LENGTH_SYMBOLS: [u32; 6] = [0, 7, 3, 2, 1, 15];
const HUFFMAN_BIT_LENGTH_LENGTHS: [u32; 6] = [2, 4, 3, 2, 2, 4];

const K_NUM_EXTRA_BITS: [u32; 128] = [
    0, 0, 0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 7, 8, 9, 10, 12, 14, 24, 0, 0, 0, 0, 0, 0,
    0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 7, 8, 9,
    10, 24, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7,
    7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13, 14, 14, 15, 15, 16, 16, 17, 17, 18, 18, 19, 19,
    20, 20, 21, 21, 22, 22, 23, 23, 24, 24,
];

const K_INSERT_OFFSET: [u32; 24] = [
    0, 1, 2, 3, 4, 5, 6, 8, 10, 14, 18, 26, 34, 50, 66, 98, 130, 194, 322, 578, 1090, 2114, 6210,
    22594,
];

static K_LOG2_BITS: [u32; 256] = [
    0, 0, 1065353216, 1070260237, 1073741824, 1075092088, 1076195335, 1077128116, 1077936128,
    1078648845, 1079286392, 1079863124, 1080389639, 1080873985, 1081322420, 1081739903, 1082130432,
    1082313855, 1082486791, 1082650374, 1082805564, 1082953181, 1083093930, 1083228421, 1083357187,
    1083480696, 1083599361, 1083713546, 1083823578, 1083929749, 1084032319, 1084131527, 1084227584,
    1084320685, 1084411007, 1084498710, 1084583943, 1084666840, 1084747526, 1084826116, 1084902716,
    1084977425, 1085050333, 1085121526, 1085191082, 1085259075, 1085325573, 1085390641, 1085454339,
    1085516724, 1085577848, 1085637762, 1085696513, 1085754144, 1085810698, 1085866214, 1085920730,
    1085974281, 1086026901, 1086078621, 1086129471, 1086179482, 1086228679, 1086277089, 1086324736,
    1086371645, 1086417837, 1086463335, 1086508159, 1086552328, 1086595862, 1086638778, 1086681095,
    1086722827, 1086763992, 1086804604, 1086844678, 1086884228, 1086923268, 1086961810, 1086999868,
    1087037453, 1087074577, 1087111251, 1087147485, 1087183291, 1087218678, 1087253656, 1087288234,
    1087322421, 1087356227, 1087389659, 1087422725, 1087455434, 1087487793, 1087519810, 1087551491,
    1087582844, 1087613876, 1087644592, 1087675000, 1087705106, 1087734914, 1087764432, 1087793665,
    1087822617, 1087851296, 1087879705, 1087907850, 1087935735, 1087963366, 1087990747, 1088017882,
    1088044776, 1088071433, 1088097857, 1088124053, 1088150023, 1088175773, 1088201305, 1088226623,
    1088251732, 1088276634, 1088301332, 1088325831, 1088350132, 1088374241, 1088398158, 1088421888,
    1088445433, 1088468797, 1088491981, 1088514989, 1088537824, 1088560487, 1088582982, 1088605311,
    1088627476, 1088649480, 1088671326, 1088693014, 1088714548, 1088735930, 1088757162, 1088778247,
    1088799185, 1088819979, 1088840631, 1088861144, 1088881518, 1088901756, 1088921859, 1088941830,
    1088961669, 1088981380, 1089000963, 1089020420, 1089039752, 1089058962, 1089078051, 1089097020,
    1089115871, 1089134605, 1089153224, 1089171729, 1089190121, 1089208403, 1089226574, 1089244637,
    1089262593, 1089280443, 1089298188, 1089315830, 1089333369, 1089350808, 1089368146, 1089385386,
    1089402528, 1089419573, 1089436523, 1089453379, 1089470141, 1089486811, 1089503389, 1089519877,
    1089536276, 1089552586, 1089568809, 1089584945, 1089600996, 1089616962, 1089632844, 1089648643,
    1089664360, 1089679996, 1089695552, 1089711028, 1089726425, 1089741744, 1089756987, 1089772152,
    1089787242, 1089802258, 1089817199, 1089832066, 1089846861, 1089861584, 1089876236, 1089890817,
    1089905328, 1089919769, 1089934143, 1089948448, 1089962686, 1089976857, 1089990962, 1090005002,
    1090018977, 1090032887, 1090046734, 1090060518, 1090074239, 1090087899, 1090101497, 1090115034,
    1090128511, 1090141928, 1090155286, 1090168585, 1090181826, 1090195009, 1090208135, 1090221205,
    1090234218, 1090247175, 1090260077, 1090272925, 1090285718, 1090298457, 1090311143, 1090323775,
    1090336356, 1090348884, 1090361360, 1090373786, 1090386160, 1090398484, 1090410758, 1090422983,
    1090435158, 1090447284, 1090459363, 1090471393, 1090483375, 1090495310, 1090507198,
];
static K_ZERO_REPS_BITS: [u64; 257] = [
    0x00000000, 0x00000000, 0x00000000, 0x00000007, 0x00000017, 0x00000027, 0x00000037, 0x00000047,
    0x00000057, 0x00000067, 0x00000077, 0x00000770, 0x00000b87, 0x00001387, 0x00001b87, 0x00002387,
    0x00002b87, 0x00003387, 0x00003b87, 0x00000397, 0x00000b97, 0x00001397, 0x00001b97, 0x00002397,
    0x00002b97, 0x00003397, 0x00003b97, 0x000003a7, 0x00000ba7, 0x000013a7, 0x00001ba7, 0x000023a7,
    0x00002ba7, 0x000033a7, 0x00003ba7, 0x000003b7, 0x00000bb7, 0x000013b7, 0x00001bb7, 0x000023b7,
    0x00002bb7, 0x000033b7, 0x00003bb7, 0x000003c7, 0x00000bc7, 0x000013c7, 0x00001bc7, 0x000023c7,
    0x00002bc7, 0x000033c7, 0x00003bc7, 0x000003d7, 0x00000bd7, 0x000013d7, 0x00001bd7, 0x000023d7,
    0x00002bd7, 0x000033d7, 0x00003bd7, 0x000003e7, 0x00000be7, 0x000013e7, 0x00001be7, 0x000023e7,
    0x00002be7, 0x000033e7, 0x00003be7, 0x000003f7, 0x00000bf7, 0x000013f7, 0x00001bf7, 0x000023f7,
    0x00002bf7, 0x000033f7, 0x00003bf7, 0x0001c387, 0x0005c387, 0x0009c387, 0x000dc387, 0x0011c387,
    0x0015c387, 0x0019c387, 0x001dc387, 0x0001cb87, 0x0005cb87, 0x0009cb87, 0x000dcb87, 0x0011cb87,
    0x0015cb87, 0x0019cb87, 0x001dcb87, 0x0001d387, 0x0005d387, 0x0009d387, 0x000dd387, 0x0011d387,
    0x0015d387, 0x0019d387, 0x001dd387, 0x0001db87, 0x0005db87, 0x0009db87, 0x000ddb87, 0x0011db87,
    0x0015db87, 0x0019db87, 0x001ddb87, 0x0001e387, 0x0005e387, 0x0009e387, 0x000de387, 0x0011e387,
    0x0015e387, 0x0019e387, 0x001de387, 0x0001eb87, 0x0005eb87, 0x0009eb87, 0x000deb87, 0x0011eb87,
    0x0015eb87, 0x0019eb87, 0x001deb87, 0x0001f387, 0x0005f387, 0x0009f387, 0x000df387, 0x0011f387,
    0x0015f387, 0x0019f387, 0x001df387, 0x0001fb87, 0x0005fb87, 0x0009fb87, 0x000dfb87, 0x0011fb87,
    0x0015fb87, 0x0019fb87, 0x001dfb87, 0x0001c397, 0x0005c397, 0x0009c397, 0x000dc397, 0x0011c397,
    0x0015c397, 0x0019c397, 0x001dc397, 0x0001cb97, 0x0005cb97, 0x0009cb97, 0x000dcb97, 0x0011cb97,
    0x0015cb97, 0x0019cb97, 0x001dcb97, 0x0001d397, 0x0005d397, 0x0009d397, 0x000dd397, 0x0011d397,
    0x0015d397, 0x0019d397, 0x001dd397, 0x0001db97, 0x0005db97, 0x0009db97, 0x000ddb97, 0x0011db97,
    0x0015db97, 0x0019db97, 0x001ddb97, 0x0001e397, 0x0005e397, 0x0009e397, 0x000de397, 0x0011e397,
    0x0015e397, 0x0019e397, 0x001de397, 0x0001eb97, 0x0005eb97, 0x0009eb97, 0x000deb97, 0x0011eb97,
    0x0015eb97, 0x0019eb97, 0x001deb97, 0x0001f397, 0x0005f397, 0x0009f397, 0x000df397, 0x0011f397,
    0x0015f397, 0x0019f397, 0x001df397, 0x0001fb97, 0x0005fb97, 0x0009fb97, 0x000dfb97, 0x0011fb97,
    0x0015fb97, 0x0019fb97, 0x001dfb97, 0x0001c3a7, 0x0005c3a7, 0x0009c3a7, 0x000dc3a7, 0x0011c3a7,
    0x0015c3a7, 0x0019c3a7, 0x001dc3a7, 0x0001cba7, 0x0005cba7, 0x0009cba7, 0x000dcba7, 0x0011cba7,
    0x0015cba7, 0x0019cba7, 0x001dcba7, 0x0001d3a7, 0x0005d3a7, 0x0009d3a7, 0x000dd3a7, 0x0011d3a7,
    0x0015d3a7, 0x0019d3a7, 0x001dd3a7, 0x0001dba7, 0x0005dba7, 0x0009dba7, 0x000ddba7, 0x0011dba7,
    0x0015dba7, 0x0019dba7, 0x001ddba7, 0x0001e3a7, 0x0005e3a7, 0x0009e3a7, 0x000de3a7, 0x0011e3a7,
    0x0015e3a7, 0x0019e3a7, 0x001de3a7, 0x0001eba7, 0x0005eba7, 0x0009eba7, 0x000deba7, 0x0011eba7,
    0x0015eba7, 0x0019eba7, 0x001deba7, 0x0001f3a7, 0x0005f3a7, 0x0009f3a7, 0x000df3a7, 0x0011f3a7,
    0x0015f3a7,
];
static K_ZERO_REPS_DEPTH: [u32; 257] = [
    0, 4, 8, 7, 7, 7, 7, 7, 7, 7, 7, 11, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14,
    14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14,
    14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14,
    14, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21,
    21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21,
    21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21,
    21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21,
    21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21,
    21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21,
    21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21,
    21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21,
];
static K_NONZERO_REPS_BITS: [u64; 257] = [
    0x0000000b, 0x0000001b, 0x0000002b, 0x0000003b, 0x000002cb, 0x000006cb, 0x00000acb, 0x00000ecb,
    0x000002db, 0x000006db, 0x00000adb, 0x00000edb, 0x000002eb, 0x000006eb, 0x00000aeb, 0x00000eeb,
    0x000002fb, 0x000006fb, 0x00000afb, 0x00000efb, 0x0000b2cb, 0x0001b2cb, 0x0002b2cb, 0x0003b2cb,
    0x0000b6cb, 0x0001b6cb, 0x0002b6cb, 0x0003b6cb, 0x0000bacb, 0x0001bacb, 0x0002bacb, 0x0003bacb,
    0x0000becb, 0x0001becb, 0x0002becb, 0x0003becb, 0x0000b2db, 0x0001b2db, 0x0002b2db, 0x0003b2db,
    0x0000b6db, 0x0001b6db, 0x0002b6db, 0x0003b6db, 0x0000badb, 0x0001badb, 0x0002badb, 0x0003badb,
    0x0000bedb, 0x0001bedb, 0x0002bedb, 0x0003bedb, 0x0000b2eb, 0x0001b2eb, 0x0002b2eb, 0x0003b2eb,
    0x0000b6eb, 0x0001b6eb, 0x0002b6eb, 0x0003b6eb, 0x0000baeb, 0x0001baeb, 0x0002baeb, 0x0003baeb,
    0x0000beeb, 0x0001beeb, 0x0002beeb, 0x0003beeb, 0x0000b2fb, 0x0001b2fb, 0x0002b2fb, 0x0003b2fb,
    0x0000b6fb, 0x0001b6fb, 0x0002b6fb, 0x0003b6fb, 0x0000bafb, 0x0001bafb, 0x0002bafb, 0x0003bafb,
    0x0000befb, 0x0001befb, 0x0002befb, 0x0003befb, 0x002cb2cb, 0x006cb2cb, 0x00acb2cb, 0x00ecb2cb,
    0x002db2cb, 0x006db2cb, 0x00adb2cb, 0x00edb2cb, 0x002eb2cb, 0x006eb2cb, 0x00aeb2cb, 0x00eeb2cb,
    0x002fb2cb, 0x006fb2cb, 0x00afb2cb, 0x00efb2cb, 0x002cb6cb, 0x006cb6cb, 0x00acb6cb, 0x00ecb6cb,
    0x002db6cb, 0x006db6cb, 0x00adb6cb, 0x00edb6cb, 0x002eb6cb, 0x006eb6cb, 0x00aeb6cb, 0x00eeb6cb,
    0x002fb6cb, 0x006fb6cb, 0x00afb6cb, 0x00efb6cb, 0x002cbacb, 0x006cbacb, 0x00acbacb, 0x00ecbacb,
    0x002dbacb, 0x006dbacb, 0x00adbacb, 0x00edbacb, 0x002ebacb, 0x006ebacb, 0x00aebacb, 0x00eebacb,
    0x002fbacb, 0x006fbacb, 0x00afbacb, 0x00efbacb, 0x002cbecb, 0x006cbecb, 0x00acbecb, 0x00ecbecb,
    0x002dbecb, 0x006dbecb, 0x00adbecb, 0x00edbecb, 0x002ebecb, 0x006ebecb, 0x00aebecb, 0x00eebecb,
    0x002fbecb, 0x006fbecb, 0x00afbecb, 0x00efbecb, 0x002cb2db, 0x006cb2db, 0x00acb2db, 0x00ecb2db,
    0x002db2db, 0x006db2db, 0x00adb2db, 0x00edb2db, 0x002eb2db, 0x006eb2db, 0x00aeb2db, 0x00eeb2db,
    0x002fb2db, 0x006fb2db, 0x00afb2db, 0x00efb2db, 0x002cb6db, 0x006cb6db, 0x00acb6db, 0x00ecb6db,
    0x002db6db, 0x006db6db, 0x00adb6db, 0x00edb6db, 0x002eb6db, 0x006eb6db, 0x00aeb6db, 0x00eeb6db,
    0x002fb6db, 0x006fb6db, 0x00afb6db, 0x00efb6db, 0x002cbadb, 0x006cbadb, 0x00acbadb, 0x00ecbadb,
    0x002dbadb, 0x006dbadb, 0x00adbadb, 0x00edbadb, 0x002ebadb, 0x006ebadb, 0x00aebadb, 0x00eebadb,
    0x002fbadb, 0x006fbadb, 0x00afbadb, 0x00efbadb, 0x002cbedb, 0x006cbedb, 0x00acbedb, 0x00ecbedb,
    0x002dbedb, 0x006dbedb, 0x00adbedb, 0x00edbedb, 0x002ebedb, 0x006ebedb, 0x00aebedb, 0x00eebedb,
    0x002fbedb, 0x006fbedb, 0x00afbedb, 0x00efbedb, 0x002cb2eb, 0x006cb2eb, 0x00acb2eb, 0x00ecb2eb,
    0x002db2eb, 0x006db2eb, 0x00adb2eb, 0x00edb2eb, 0x002eb2eb, 0x006eb2eb, 0x00aeb2eb, 0x00eeb2eb,
    0x002fb2eb, 0x006fb2eb, 0x00afb2eb, 0x00efb2eb, 0x002cb6eb, 0x006cb6eb, 0x00acb6eb, 0x00ecb6eb,
    0x002db6eb, 0x006db6eb, 0x00adb6eb, 0x00edb6eb, 0x002eb6eb, 0x006eb6eb, 0x00aeb6eb, 0x00eeb6eb,
    0x002fb6eb, 0x006fb6eb, 0x00afb6eb, 0x00efb6eb, 0x002cbaeb, 0x006cbaeb, 0x00acbaeb, 0x00ecbaeb,
    0x002dbaeb, 0x006dbaeb, 0x00adbaeb, 0x00edbaeb, 0x002ebaeb, 0x006ebaeb, 0x00aebaeb, 0x00eebaeb,
    0x002fbaeb,
];
static K_NONZERO_REPS_DEPTH: [u32; 257] = [
    6, 6, 6, 6, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 18, 18, 18, 18, 18,
    18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18,
    18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18,
    18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 18, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24,
    24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24,
    24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24,
    24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24,
    24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24,
    24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24,
    24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24,
    24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24,
];

#[derive(Clone, Copy)]
struct HuffmanTree {
    total_count: u32,
    index_left: i16,
    index_right_or_value: i16,
}

struct BitWriter<'a> {
    storage: &'a mut [u8],
    pos: u64,
}

fn write_bits(w: &mut BitWriter<'_>, n_bits: u64, bits: u64) {
    let byte = (w.pos >> 3) as usize;
    let mut v = w.storage[byte] as u64;
    v |= bits << (w.pos & 7);
    w.storage[byte..byte + 8].copy_from_slice(&v.to_le_bytes());
    w.pos += n_bits;
}

fn write_single_bit(w: &mut BitWriter<'_>, bit: bool) {
    write_bits(w, 1, u64::from(bit));
}

fn log2_floor_non_zero(n: u64) -> u32 {
    63 - n.leading_zeros()
}

fn fast_log2(v: u64) -> f64 {
    if v < 256 {
        f32::from_bits(K_LOG2_BITS[v as usize]) as f64
    } else {
        (v as f64).log2()
    }
}

fn shannon_entropy(population: &[u32], size: usize) -> (f64, u64) {
    let mut sum = 0u64;
    let mut retval = 0.0f64;
    for i in 0..size {
        let p = population[i] as u64;
        sum += p;
        retval -= (p as f64) * fast_log2(p);
    }
    if sum != 0 {
        retval += (sum as f64) * fast_log2(sum);
    }
    (retval, sum)
}

fn bits_entropy(population: &[u32], size: usize) -> f64 {
    let (mut retval, sum) = shannon_entropy(population, size);
    if retval < sum as f64 {
        retval = sum as f64;
    }
    retval
}

fn hash_table_size(max_table_size: u64, input_size: u64) -> u64 {
    let mut htsize = 256u64;
    while htsize < max_table_size && htsize < input_size {
        htsize <<= 1;
    }
    htsize
}

fn encode_window_bits(lgwin: i32) -> (u16, u8) {
    // lgwin == 18, large_window == false.
    let last_bytes = (((lgwin - 17) << 1) | 0x01) as u16;
    (last_bytes, 4)
}

fn load_u64(data: &[u8], abs: usize) -> u64 {
    u64::from_le_bytes(data[abs..abs + 8].try_into().unwrap())
}

fn hash1(data: &[u8], abs: usize, shift: u32, length: u32) -> u32 {
    let h = load_u64(data, abs)
        .wrapping_shl((8 - length) * 8)
        .wrapping_mul(HASH_MUL32);
    (h >> shift) as u32
}

fn hash_bytes_at_offset(v: u64, offset: u32, shift: u32, length: u32) -> u32 {
    let h = (v >> (8 * offset))
        .wrapping_shl((8 - length) * 8)
        .wrapping_mul(HASH_MUL32);
    (h >> shift) as u32
}

fn is_match_abs(data: &[u8], a: usize, b: usize, length: u32) -> bool {
    let a4 = u32::from_le_bytes(data[a..a + 4].try_into().unwrap());
    let b4 = u32::from_le_bytes(data[b..b + 4].try_into().unwrap());
    if a4 != b4 {
        return false;
    }
    if length == 4 {
        return true;
    }
    data[a + 4] == data[b + 4] && data[a + 5] == data[b + 5]
}

fn find_match_length(s1: &[u8], s2: &[u8], limit: usize) -> u64 {
    if limit == 0 {
        return 0;
    }
    let s1 = &s1[..limit];
    let s2 = &s2[..limit];
    let mut matched = 0usize;
    while matched + 8 <= limit {
        let w1 = u64::from_le_bytes(s1[matched..matched + 8].try_into().unwrap());
        let w2 = u64::from_le_bytes(s2[matched..matched + 8].try_into().unwrap());
        if w1 != w2 {
            return (matched + (((w1 ^ w2).trailing_zeros() >> 3) as usize)) as u64;
        }
        matched += 8;
    }
    while matched < limit && s1[matched] == s2[matched] {
        matched += 1;
    }
    matched as u64
}

fn sort_huffman_less(a: HuffmanTree, b: HuffmanTree) -> bool {
    if a.total_count != b.total_count {
        a.total_count < b.total_count
    } else {
        a.index_right_or_value > b.index_right_or_value
    }
}

fn sort_huffman_tree_items(items: &mut [HuffmanTree], n: usize) {
    if n < 13 {
        let mut i = 1usize;
        while i < n {
            let tmp = items[i];
            let mut k = i;
            let mut j = i - 1;
            while sort_huffman_less(tmp, items[j]) {
                items[k] = items[j];
                k = j;
                if j == 0 {
                    break;
                }
                j -= 1;
            }
            items[k] = tmp;
            i += 1;
        }
        return;
    }
    let mut g = if n < 57 { 2 } else { 0 };
    while g < 6 {
        let gap = HUFFMAN_GAPS[g];
        let mut i = gap;
        while i < n {
            let mut j = i;
            let tmp = items[i];
            while j >= gap && sort_huffman_less(tmp, items[j - gap]) {
                items[j] = items[j - gap];
                j -= gap;
            }
            items[j] = tmp;
            i += 1;
        }
        g += 1;
    }
}

fn set_depth(p0: i32, pool: &[HuffmanTree], depth: &mut [u8], max_depth: i32) -> bool {
    let mut stack = [0i32; 16];
    let mut level = 0i32;
    let mut p = p0;
    stack[0] = -1;
    loop {
        if pool[p as usize].index_left >= 0 {
            level += 1;
            if level > max_depth {
                return false;
            }
            stack[level as usize] = pool[p as usize].index_right_or_value as i32;
            p = pool[p as usize].index_left as i32;
            continue;
        } else {
            depth[pool[p as usize].index_right_or_value as usize] = level as u8;
        }
        while level >= 0 && stack[level as usize] == -1 {
            level -= 1;
        }
        if level < 0 {
            return true;
        }
        p = stack[level as usize];
        stack[level as usize] = -1;
    }
}

fn create_huffman_tree(
    data: &[u32],
    length: usize,
    tree_limit: i32,
    tree: &mut [HuffmanTree],
    depth: &mut [u8],
) {
    let sentinel = HuffmanTree {
        total_count: u32::MAX,
        index_left: -1,
        index_right_or_value: -1,
    };
    let mut count_limit = 1u32;
    loop {
        let mut n = 0usize;
        let mut i = length;
        while i != 0 {
            i -= 1;
            if data[i] != 0 {
                let count = data[i].max(count_limit);
                tree[n] = HuffmanTree {
                    total_count: count,
                    index_left: -1,
                    index_right_or_value: i as i16,
                };
                n += 1;
            }
        }
        if n == 1 {
            depth[tree[0].index_right_or_value as usize] = 1;
            break;
        }
        sort_huffman_tree_items(tree, n);
        tree[n] = sentinel;
        tree[n + 1] = sentinel;
        let mut leaf = 0usize;
        let mut parent = n + 1;
        let mut k = n - 1;
        while k != 0 {
            let left = if tree[leaf].total_count <= tree[parent].total_count {
                let v = leaf;
                leaf += 1;
                v
            } else {
                let v = parent;
                parent += 1;
                v
            };
            let right = if tree[leaf].total_count <= tree[parent].total_count {
                let v = leaf;
                leaf += 1;
                v
            } else {
                let v = parent;
                parent += 1;
                v
            };
            let j_end = 2 * n - k;
            tree[j_end].total_count = tree[left].total_count + tree[right].total_count;
            tree[j_end].index_left = left as i16;
            tree[j_end].index_right_or_value = right as i16;
            tree[j_end + 1] = sentinel;
            k -= 1;
        }
        if set_depth((2 * n - 1) as i32, tree, depth, tree_limit) {
            break;
        }
        count_limit = count_limit.wrapping_mul(2);
    }
}

fn reverse_range(v: &mut [u8], mut start: usize, mut end: usize) {
    end -= 1;
    while start < end {
        v.swap(start, end);
        start += 1;
        end -= 1;
    }
}

fn write_huffman_tree_repetitions(
    previous_value: u8,
    value: u8,
    mut repetitions: usize,
    tree_size: &mut usize,
    tree: &mut [u8],
    extra_bits_data: &mut [u8],
) {
    if previous_value != value {
        tree[*tree_size] = value;
        extra_bits_data[*tree_size] = 0;
        *tree_size += 1;
        repetitions -= 1;
    }
    if repetitions == 7 {
        tree[*tree_size] = value;
        extra_bits_data[*tree_size] = 0;
        *tree_size += 1;
        repetitions -= 1;
    }
    if repetitions < 3 {
        for _ in 0..repetitions {
            tree[*tree_size] = value;
            extra_bits_data[*tree_size] = 0;
            *tree_size += 1;
        }
    } else {
        let start = *tree_size;
        repetitions -= 3;
        loop {
            tree[*tree_size] = REPEAT_PREVIOUS_CODE_LENGTH;
            extra_bits_data[*tree_size] = (repetitions & 0x3) as u8;
            *tree_size += 1;
            repetitions >>= 2;
            if repetitions == 0 {
                break;
            }
            repetitions -= 1;
        }
        reverse_range(tree, start, *tree_size);
        reverse_range(extra_bits_data, start, *tree_size);
    }
}

fn write_huffman_tree_repetitions_zeros(
    mut repetitions: usize,
    tree_size: &mut usize,
    tree: &mut [u8],
    extra_bits_data: &mut [u8],
) {
    if repetitions == 11 {
        tree[*tree_size] = 0;
        extra_bits_data[*tree_size] = 0;
        *tree_size += 1;
        repetitions -= 1;
    }
    if repetitions < 3 {
        for _ in 0..repetitions {
            tree[*tree_size] = 0;
            extra_bits_data[*tree_size] = 0;
            *tree_size += 1;
        }
    } else {
        let start = *tree_size;
        repetitions -= 3;
        loop {
            tree[*tree_size] = REPEAT_ZERO_CODE_LENGTH;
            extra_bits_data[*tree_size] = (repetitions & 0x7) as u8;
            *tree_size += 1;
            repetitions >>= 3;
            if repetitions == 0 {
                break;
            }
            repetitions -= 1;
        }
        reverse_range(tree, start, *tree_size);
        reverse_range(extra_bits_data, start, *tree_size);
    }
}

fn decide_over_rle_use(depth: &[u8], length: usize) -> (bool, bool) {
    let mut total_reps_zero = 0usize;
    let mut total_reps_non_zero = 0usize;
    let mut count_reps_zero = 1usize;
    let mut count_reps_non_zero = 1usize;
    let mut i = 0usize;
    while i < length {
        let value = depth[i];
        let mut reps = 1usize;
        let mut k = i + 1;
        while k < length && depth[k] == value {
            reps += 1;
            k += 1;
        }
        if reps >= 3 && value == 0 {
            total_reps_zero += reps;
            count_reps_zero += 1;
        }
        if reps >= 4 && value != 0 {
            total_reps_non_zero += reps;
            count_reps_non_zero += 1;
        }
        i += reps;
    }
    (
        total_reps_non_zero > count_reps_non_zero * 2,
        total_reps_zero > count_reps_zero * 2,
    )
}

fn write_huffman_tree(
    depth: &[u8],
    length: usize,
    tree_size: &mut usize,
    tree: &mut [u8],
    extra_bits_data: &mut [u8],
) {
    let mut previous_value = INITIAL_REPEATED_CODE_LENGTH;
    let mut new_length = length;
    for i in 0..length {
        if depth[length - i - 1] == 0 {
            new_length -= 1;
        } else {
            break;
        }
    }
    let (use_rle_for_non_zero, use_rle_for_zero) = if length > 50 {
        decide_over_rle_use(depth, new_length)
    } else {
        (false, false)
    };
    let mut i = 0usize;
    while i < new_length {
        let value = depth[i];
        let mut reps = 1usize;
        if (value != 0 && use_rle_for_non_zero) || (value == 0 && use_rle_for_zero) {
            let mut k = i + 1;
            while k < new_length && depth[k] == value {
                reps += 1;
                k += 1;
            }
        }
        if value == 0 {
            write_huffman_tree_repetitions_zeros(reps, tree_size, tree, extra_bits_data);
        } else {
            write_huffman_tree_repetitions(
                previous_value,
                value,
                reps,
                tree_size,
                tree,
                extra_bits_data,
            );
            previous_value = value;
        }
        i += reps;
    }
}

fn reverse_bits(num_bits: u32, mut bits: u16) -> u16 {
    let mut retval = REVERSE_BITS_LUT[(bits & 0x0F) as usize];
    let mut i = 4u32;
    while i < num_bits {
        retval <<= 4;
        bits >>= 4;
        retval |= REVERSE_BITS_LUT[(bits & 0x0F) as usize];
        i += 4;
    }
    retval >>= num_bits.wrapping_neg() & 0x03;
    retval as u16
}

fn convert_bit_depths_to_symbols(depth: &[u8], len: usize, bits: &mut [u16]) {
    let mut bl_count = [0u16; 16];
    let mut next_code = [0u16; 16];
    for i in 0..len {
        bl_count[depth[i] as usize] += 1;
    }
    bl_count[0] = 0;
    next_code[0] = 0;
    let mut code = 0i32;
    for i in 1..16 {
        code = (code + bl_count[i - 1] as i32) << 1;
        next_code[i] = code as u16;
    }
    for i in 0..len {
        if depth[i] != 0 {
            bits[i] = reverse_bits(depth[i] as u32, next_code[depth[i] as usize]);
            next_code[depth[i] as usize] += 1;
        }
    }
}

fn store_huffman_tree_of_huffman_tree_to_bit_mask(
    num_codes: i32,
    code_length_bitdepth: &[u8],
    w: &mut BitWriter<'_>,
) {
    let mut skip_some = 0u64;
    let mut codes_to_store = CODE_LENGTH_CODES;
    if num_codes > 1 {
        while codes_to_store > 0 {
            if code_length_bitdepth[CODE_LENGTH_ORDER[codes_to_store - 1] as usize] != 0 {
                break;
            }
            codes_to_store -= 1;
        }
    }
    if code_length_bitdepth[CODE_LENGTH_ORDER[0] as usize] == 0
        && code_length_bitdepth[CODE_LENGTH_ORDER[1] as usize] == 0
    {
        skip_some = 2;
        if code_length_bitdepth[CODE_LENGTH_ORDER[2] as usize] == 0 {
            skip_some = 3;
        }
    }
    write_bits(w, 2, skip_some);
    for i in skip_some as usize..codes_to_store {
        let l = code_length_bitdepth[CODE_LENGTH_ORDER[i] as usize] as usize;
        write_bits(
            w,
            HUFFMAN_BIT_LENGTH_LENGTHS[l] as u64,
            HUFFMAN_BIT_LENGTH_SYMBOLS[l] as u64,
        );
    }
}

fn store_huffman_tree_to_bit_mask(
    huffman_tree_size: usize,
    huffman_tree: &[u8],
    huffman_tree_extra_bits: &[u8],
    code_length_bitdepth: &[u8],
    code_length_bitdepth_symbols: &[u16],
    w: &mut BitWriter<'_>,
) {
    for i in 0..huffman_tree_size {
        let ix = huffman_tree[i] as usize;
        write_bits(
            w,
            code_length_bitdepth[ix] as u64,
            code_length_bitdepth_symbols[ix] as u64,
        );
        match ix as u8 {
            REPEAT_PREVIOUS_CODE_LENGTH => write_bits(w, 2, huffman_tree_extra_bits[i] as u64),
            REPEAT_ZERO_CODE_LENGTH => write_bits(w, 3, huffman_tree_extra_bits[i] as u64),
            _ => {}
        }
    }
}

fn store_huffman_tree(depths: &[u8], num: usize, tree: &mut [HuffmanTree], w: &mut BitWriter<'_>) {
    let mut huffman_tree = [0u8; NUM_COMMAND_SYMBOLS];
    let mut huffman_tree_extra_bits = [0u8; NUM_COMMAND_SYMBOLS];
    let mut huffman_tree_size = 0usize;
    let mut code_length_bitdepth = [0u8; CODE_LENGTH_CODES];
    let mut code_length_bitdepth_symbols = [0u16; CODE_LENGTH_CODES];
    let mut huffman_tree_histogram = [0u32; CODE_LENGTH_CODES];
    write_huffman_tree(
        depths,
        num,
        &mut huffman_tree_size,
        &mut huffman_tree,
        &mut huffman_tree_extra_bits,
    );
    for i in 0..huffman_tree_size {
        huffman_tree_histogram[huffman_tree[i] as usize] += 1;
    }
    let mut num_codes = 0i32;
    let mut code = 0usize;
    for i in 0..CODE_LENGTH_CODES {
        if huffman_tree_histogram[i] != 0 {
            if num_codes == 0 {
                code = i;
                num_codes = 1;
            } else if num_codes == 1 {
                num_codes = 2;
                break;
            }
        }
    }
    create_huffman_tree(
        &huffman_tree_histogram,
        CODE_LENGTH_CODES,
        5,
        tree,
        &mut code_length_bitdepth,
    );
    convert_bit_depths_to_symbols(
        &code_length_bitdepth,
        CODE_LENGTH_CODES,
        &mut code_length_bitdepth_symbols,
    );
    store_huffman_tree_of_huffman_tree_to_bit_mask(num_codes, &code_length_bitdepth, w);
    if num_codes == 1 {
        code_length_bitdepth[code] = 0;
    }
    store_huffman_tree_to_bit_mask(
        huffman_tree_size,
        &huffman_tree,
        &huffman_tree_extra_bits,
        &code_length_bitdepth,
        &code_length_bitdepth_symbols,
        w,
    );
}

#[derive(Clone, Copy)]
struct SymCount {
    symbol: u32,
    count: u32,
}

fn sc_less(a: SymCount, b: SymCount) -> bool {
    a.count > b.count
}

fn insertion_sort_sc(data: &mut [SymCount], a: usize, b: usize) {
    let mut i = a + 1;
    while i < b {
        let mut j = i;
        while j > a && sc_less(data[j], data[j - 1]) {
            data.swap(j, j - 1);
            j -= 1;
        }
        i += 1;
    }
}

fn sift_down_sc(data: &mut [SymCount], mut root: usize, hi: usize, first: usize) {
    loop {
        let mut child = 2 * root + 1;
        if child >= hi {
            break;
        }
        if child + 1 < hi && sc_less(data[first + child], data[first + child + 1]) {
            child += 1;
        }
        if !sc_less(data[first + root], data[first + child]) {
            return;
        }
        data.swap(first + root, first + child);
        root = child;
    }
}

fn heap_sort_sc(data: &mut [SymCount], a: usize, b: usize) {
    let first = a;
    let hi = b - a;
    if hi == 0 {
        return;
    }
    let mut i = (hi - 1) / 2;
    loop {
        sift_down_sc(data, i, hi, first);
        if i == 0 {
            break;
        }
        i -= 1;
    }
    let mut i = hi - 1;
    loop {
        data.swap(first, first + i);
        sift_down_sc(data, 0, i, first);
        if i == 0 {
            break;
        }
        i -= 1;
    }
}

struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

fn next_power_of_two(length: usize) -> u64 {
    let shift = usize::BITS - length.leading_zeros();
    1u64 << shift
}

fn break_patterns_sc(data: &mut [SymCount], a: usize, b: usize) {
    let length = b - a;
    if length >= 8 {
        let mut random = XorShift(length as u64);
        let modulus = next_power_of_two(length);
        let mut idx = a + (length / 4) * 2 - 1;
        let end = a + (length / 4) * 2 + 1;
        while idx <= end {
            let mut other = (random.next() & (modulus - 1)) as usize;
            if other >= length {
                other -= length;
            }
            data.swap(idx, a + other);
            idx += 1;
        }
    }
}

fn order2_sc(data: &[SymCount], a: usize, b: usize, swaps: &mut i32) -> (usize, usize) {
    if sc_less(data[b], data[a]) {
        *swaps += 1;
        (b, a)
    } else {
        (a, b)
    }
}

#[allow(unused_assignments)]
fn median_sc(
    data: &[SymCount],
    mut a: usize,
    mut b: usize,
    mut c: usize,
    swaps: &mut i32,
) -> usize {
    (a, b) = order2_sc(data, a, b, swaps);
    (b, c) = order2_sc(data, b, c, swaps);
    (a, b) = order2_sc(data, a, b, swaps);
    let _ = a;
    b
}

fn median_adjacent_sc(data: &[SymCount], a: usize, swaps: &mut i32) -> usize {
    median_sc(data, a - 1, a, a + 1, swaps)
}

fn reverse_sc(data: &mut [SymCount], a: usize, b: usize) {
    let mut i = a;
    let mut j = b - 1;
    while i < j {
        data.swap(i, j);
        i += 1;
        j -= 1;
    }
}

const HINT_UNKNOWN: i32 = 0;
const HINT_INCREASING: i32 = 1;
const HINT_DECREASING: i32 = 2;

fn choose_pivot_sc(data: &[SymCount], a: usize, b: usize) -> (usize, i32) {
    const SHORTEST_NINTHER: usize = 50;
    const MAX_SWAPS: i32 = 4 * 3;
    let l = b - a;
    let mut swaps = 0i32;
    let mut i = a + (l / 4);
    let mut j = a + (l / 4) * 2;
    let mut k = a + (l / 4) * 3;
    if l >= 8 {
        if l >= SHORTEST_NINTHER {
            i = median_adjacent_sc(data, i, &mut swaps);
            j = median_adjacent_sc(data, j, &mut swaps);
            k = median_adjacent_sc(data, k, &mut swaps);
        }
        j = median_sc(data, i, j, k, &mut swaps);
    }
    let hint = if swaps == 0 {
        HINT_INCREASING
    } else if swaps == MAX_SWAPS {
        HINT_DECREASING
    } else {
        HINT_UNKNOWN
    };
    (j, hint)
}

fn partial_insertion_sort_sc(data: &mut [SymCount], a: usize, b: usize) -> bool {
    const MAX_STEPS: i32 = 5;
    const SHORTEST_SHIFTING: usize = 50;
    let mut i = a + 1;
    let mut steps = 0i32;
    while steps < MAX_STEPS {
        while i < b && !sc_less(data[i], data[i - 1]) {
            i += 1;
        }
        if i == b {
            return true;
        }
        if b - a < SHORTEST_SHIFTING {
            return false;
        }
        data.swap(i, i - 1);
        if i - a >= 2 {
            let mut j = i - 1;
            while j >= 1 {
                if !sc_less(data[j], data[j - 1]) {
                    break;
                }
                data.swap(j, j - 1);
                j -= 1;
            }
        }
        if b - i >= 2 {
            let mut j = i + 1;
            while j < b {
                if !sc_less(data[j], data[j - 1]) {
                    break;
                }
                data.swap(j, j - 1);
                j += 1;
            }
        }
        steps += 1;
    }
    false
}

fn partition_sc(data: &mut [SymCount], a: usize, b: usize, pivot: usize) -> (usize, bool) {
    data.swap(a, pivot);
    let mut i = a + 1;
    let mut j = b - 1;
    while i <= j && sc_less(data[i], data[a]) {
        i += 1;
    }
    while i <= j && !sc_less(data[j], data[a]) {
        j -= 1;
    }
    if i > j {
        data.swap(j, a);
        return (j, true);
    }
    data.swap(i, j);
    i += 1;
    j -= 1;
    loop {
        while i <= j && sc_less(data[i], data[a]) {
            i += 1;
        }
        while i <= j && !sc_less(data[j], data[a]) {
            j -= 1;
        }
        if i > j {
            break;
        }
        data.swap(i, j);
        i += 1;
        j -= 1;
    }
    data.swap(j, a);
    (j, false)
}

fn partition_equal_sc(data: &mut [SymCount], a: usize, b: usize, pivot: usize) -> usize {
    data.swap(a, pivot);
    let mut i = a + 1;
    let mut j = b - 1;
    loop {
        while i <= j && !sc_less(data[a], data[i]) {
            i += 1;
        }
        while i <= j && sc_less(data[a], data[j]) {
            j -= 1;
        }
        if i > j {
            break;
        }
        data.swap(i, j);
        i += 1;
        j -= 1;
    }
    i
}

fn pdqsort_sc(data: &mut [SymCount], mut a: usize, mut b: usize, mut limit: i32) {
    const MAX_INSERTION: usize = 12;
    let mut was_balanced = true;
    let mut was_partitioned = true;
    loop {
        let length = b - a;
        if length <= MAX_INSERTION {
            insertion_sort_sc(data, a, b);
            return;
        }
        if limit == 0 {
            heap_sort_sc(data, a, b);
            return;
        }
        if !was_balanced {
            break_patterns_sc(data, a, b);
            limit -= 1;
        }
        let (mut pivot, mut hint) = choose_pivot_sc(data, a, b);
        if hint == HINT_DECREASING {
            reverse_sc(data, a, b);
            pivot = (b - 1) - (pivot - a);
            hint = HINT_INCREASING;
        }
        if was_balanced
            && was_partitioned
            && hint == HINT_INCREASING
            && partial_insertion_sort_sc(data, a, b)
        {
            return;
        }
        if a > 0 && !sc_less(data[a - 1], data[pivot]) {
            a = partition_equal_sc(data, a, b, pivot);
            continue;
        }
        let (mid, already_partitioned) = partition_sc(data, a, b, pivot);
        was_partitioned = already_partitioned;
        let left_len = mid - a;
        let right_len = b - mid;
        let balance_threshold = length / 8;
        if left_len < right_len {
            was_balanced = left_len >= balance_threshold;
            pdqsort_sc(data, a, mid, limit);
            a = mid + 1;
        } else {
            was_balanced = right_len >= balance_threshold;
            pdqsort_sc(data, mid + 1, b, limit);
            b = mid;
        }
    }
}

fn go_sort_desc_count(symbols: &mut [SymCount]) {
    let n = symbols.len();
    if n == 0 {
        return;
    }
    let limit = (usize::BITS - n.leading_zeros()) as i32;
    pdqsort_sc(symbols, 0, n, limit);
}

fn choose_bit_depths(histogram: &[u32], depth: &mut [u8], max_bits: i32) {
    let total_code_space = 1i32 << max_bits;
    let mut symbols = Vec::with_capacity(histogram.len());
    let mut total_count = 0u32;
    for (i, &n) in histogram.iter().enumerate() {
        if n != 0 {
            symbols.push(SymCount {
                symbol: i as u32,
                count: n,
            });
            total_count += n;
        }
    }
    go_sort_desc_count(&mut symbols);
    let mut boundaries = vec![0usize; max_bits as usize + 1];
    let mut code_space_used = 0i32;
    let total_ratio = total_count as f64 / total_code_space as f64;
    let mut current_depth = 1i32;
    for (i, symbol) in symbols.iter().enumerate() {
        while current_depth < max_bits
            && (symbol.count as f64) / ((1i32 << (max_bits - current_depth)) as f64) < total_ratio
        {
            current_depth += 1;
            boundaries[current_depth as usize] = i;
        }
        code_space_used += 1i32 << (max_bits - current_depth);
    }
    let mut i = current_depth + 1;
    while i <= max_bits {
        boundaries[i as usize] = symbols.len();
        i += 1;
    }
    while code_space_used < total_code_space {
        let available = total_code_space - code_space_used;
        let mut best_ratio = 0.0f64;
        let mut best_boundary = 0usize;
        let mut bi = 2i32;
        while bi <= max_bits {
            let cost = 1i32 << (max_bits - bi);
            if cost > available {
                bi += 1;
                continue;
            }
            if boundaries[bi as usize] == symbols.len() {
                bi += 1;
                continue;
            }
            if bi < max_bits && boundaries[bi as usize] == boundaries[bi as usize + 1] {
                bi += 1;
                continue;
            }
            let ratio = symbols[boundaries[bi as usize]].count as f64 / cost as f64;
            if ratio > best_ratio {
                best_ratio = ratio;
                best_boundary = bi as usize;
            }
            bi += 1;
        }
        boundaries[best_boundary] += 1;
        code_space_used += 1i32 << (max_bits - best_boundary as i32);
    }
    for d in depth.iter_mut() {
        *d = 0;
    }
    let mut di = 1i32;
    while di < max_bits {
        let mut j = boundaries[di as usize];
        while j < boundaries[di as usize + 1] {
            depth[symbols[j].symbol as usize] = di as u8;
            j += 1;
        }
        di += 1;
    }
    let mut j = boundaries[max_bits as usize];
    while j < symbols.len() {
        depth[symbols[j].symbol as usize] = max_bits as u8;
        j += 1;
    }
}

fn store_static_code_length_code(w: &mut BitWriter<'_>) {
    write_bits(w, 40, 0x0000FF55555554);
}

fn build_and_store_huffman_tree_fast(
    histogram: &[u32],
    histogram_total: u64,
    max_bits: u64,
    depth: &mut [u8],
    bits: &mut [u16],
    w: &mut BitWriter<'_>,
) {
    let mut count = 0usize;
    let mut symbols = [0usize; 4];
    let mut length = 0usize;
    let mut total = histogram_total;
    while total != 0 {
        if histogram[length] != 0 {
            if count < 4 {
                symbols[count] = length;
            }
            count += 1;
            total -= histogram[length] as u64;
        }
        length += 1;
    }
    if count <= 1 {
        write_bits(w, 4, 1);
        write_bits(w, max_bits, symbols[0] as u64);
        depth[symbols[0]] = 0;
        bits[symbols[0]] = 0;
        return;
    }
    choose_bit_depths(&histogram[..length], &mut depth[..length], 14);
    convert_bit_depths_to_symbols(depth, length, bits);
    if count <= 4 {
        write_bits(w, 2, 1);
        write_bits(w, 2, count as u64 - 1);
        for i in 0..count {
            for j in i + 1..count {
                if depth[symbols[j]] < depth[symbols[i]] {
                    symbols.swap(i, j);
                }
            }
        }
        if count == 2 {
            write_bits(w, max_bits, symbols[0] as u64);
            write_bits(w, max_bits, symbols[1] as u64);
        } else if count == 3 {
            write_bits(w, max_bits, symbols[0] as u64);
            write_bits(w, max_bits, symbols[1] as u64);
            write_bits(w, max_bits, symbols[2] as u64);
        } else {
            write_bits(w, max_bits, symbols[0] as u64);
            write_bits(w, max_bits, symbols[1] as u64);
            write_bits(w, max_bits, symbols[2] as u64);
            write_bits(w, max_bits, symbols[3] as u64);
            let tmp = if depth[symbols[0]] == 1 { 1 } else { 0 };
            write_bits(w, 1, tmp);
        }
    } else {
        let mut previous_value = 8u8;
        store_static_code_length_code(w);
        let mut i = 0usize;
        while i < length {
            let value = depth[i];
            let mut reps = 1usize;
            let mut k = i + 1;
            while k < length && depth[k] == value {
                reps += 1;
                k += 1;
            }
            i += reps;
            if value == 0 {
                write_bits(w, K_ZERO_REPS_DEPTH[reps] as u64, K_ZERO_REPS_BITS[reps]);
            } else {
                if previous_value != value {
                    write_bits(
                        w,
                        K_CODE_LENGTH_DEPTH[value as usize] as u64,
                        K_CODE_LENGTH_BITS[value as usize] as u64,
                    );
                    reps -= 1;
                }
                if reps < 3 {
                    while reps != 0 {
                        reps -= 1;
                        write_bits(
                            w,
                            K_CODE_LENGTH_DEPTH[value as usize] as u64,
                            K_CODE_LENGTH_BITS[value as usize] as u64,
                        );
                    }
                } else {
                    reps -= 3;
                    write_bits(
                        w,
                        K_NONZERO_REPS_DEPTH[reps] as u64,
                        K_NONZERO_REPS_BITS[reps],
                    );
                }
                previous_value = value;
            }
        }
    }
}

fn build_and_store_command_prefix_code(
    histogram: &[u32],
    depth: &mut [u8],
    bits: &mut [u16],
    w: &mut BitWriter<'_>,
) {
    let mut tree = [HuffmanTree {
        total_count: 0,
        index_left: 0,
        index_right_or_value: 0,
    }; 129];
    let mut cmd_depth = [0u8; NUM_COMMAND_SYMBOLS];
    let mut cmd_bits = [0u16; 64];
    create_huffman_tree(&histogram[..64], 64, 15, &mut tree, &mut depth[..64]);
    create_huffman_tree(&histogram[64..128], 64, 14, &mut tree, &mut depth[64..128]);
    cmd_depth[..24].copy_from_slice(&depth[24..48]);
    cmd_depth[24..32].copy_from_slice(&depth[..8]);
    cmd_depth[32..40].copy_from_slice(&depth[48..56]);
    cmd_depth[40..48].copy_from_slice(&depth[8..16]);
    cmd_depth[48..56].copy_from_slice(&depth[56..64]);
    cmd_depth[56..64].copy_from_slice(&depth[16..24]);
    convert_bit_depths_to_symbols(&cmd_depth[..64], 64, &mut cmd_bits);
    bits[..8].copy_from_slice(&cmd_bits[24..32]);
    bits[8..16].copy_from_slice(&cmd_bits[40..48]);
    bits[16..24].copy_from_slice(&cmd_bits[56..64]);
    bits[24..48].copy_from_slice(&cmd_bits[..24]);
    bits[48..56].copy_from_slice(&cmd_bits[32..40]);
    bits[56..64].copy_from_slice(&cmd_bits[48..56]);
    convert_bit_depths_to_symbols(&depth[64..128], 64, &mut bits[64..128]);

    cmd_depth[..64].fill(0);
    cmd_depth[..8].copy_from_slice(&depth[24..32]);
    cmd_depth[64..72].copy_from_slice(&depth[32..40]);
    cmd_depth[128..136].copy_from_slice(&depth[40..48]);
    cmd_depth[192..200].copy_from_slice(&depth[48..56]);
    cmd_depth[384..392].copy_from_slice(&depth[56..64]);
    for i in 0..8 {
        cmd_depth[128 + 8 * i] = depth[i];
        cmd_depth[256 + 8 * i] = depth[8 + i];
        cmd_depth[448 + 8 * i] = depth[16 + i];
    }
    store_huffman_tree(&cmd_depth, NUM_COMMAND_SYMBOLS, &mut tree, w);
    store_huffman_tree(&depth[64..128], 64, &mut tree, w);
}

fn emit_insert_len(insertlen: u32, commands: &mut [u32], cmd_i: &mut usize) {
    let cmd = if insertlen < 6 {
        insertlen
    } else if insertlen < 130 {
        let tail = insertlen - 2;
        let nbits = log2_floor_non_zero(tail as u64) - 1;
        let prefix = tail >> nbits;
        let inscode = (nbits << 1) + prefix + 2;
        let extra = tail - (prefix << nbits);
        inscode | extra << 8
    } else if insertlen < 2114 {
        let tail = insertlen - 66;
        let nbits = log2_floor_non_zero(tail as u64);
        let code = nbits + 10;
        let extra = tail - (1 << nbits);
        code | extra << 8
    } else if insertlen < 6210 {
        let extra = insertlen - 2114;
        21 | extra << 8
    } else if insertlen < 22594 {
        let extra = insertlen - 6210;
        22 | extra << 8
    } else {
        let extra = insertlen - 22594;
        23 | extra << 8
    };
    commands[*cmd_i] = cmd;
    *cmd_i += 1;
}

fn emit_copy_len(copylen: u64, commands: &mut [u32], cmd_i: &mut usize) {
    let cmd = if copylen < 10 {
        (copylen + 38) as u32
    } else if copylen < 134 {
        let tail = (copylen - 6) as u32;
        let nbits = log2_floor_non_zero(tail as u64) - 1;
        let prefix = tail >> nbits;
        let code = (nbits << 1) + prefix + 44;
        let extra = tail - (prefix << nbits);
        code | extra << 8
    } else if copylen < 2118 {
        let tail = (copylen - 70) as u32;
        let nbits = log2_floor_non_zero(tail as u64);
        let code = nbits + 52;
        let extra = tail - (1 << nbits);
        code | extra << 8
    } else {
        let extra = (copylen - 2118) as u32;
        63 | extra << 8
    };
    commands[*cmd_i] = cmd;
    *cmd_i += 1;
}

fn emit_copy_len_last_distance(copylen: u64, commands: &mut [u32], cmd_i: &mut usize) {
    if copylen < 12 {
        commands[*cmd_i] = (copylen + 20) as u32;
        *cmd_i += 1;
    } else if copylen < 72 {
        let tail = (copylen - 8) as u32;
        let nbits = log2_floor_non_zero(tail as u64) - 1;
        let prefix = tail >> nbits;
        let code = (nbits << 1) + prefix + 28;
        let extra = tail - (prefix << nbits);
        commands[*cmd_i] = code | extra << 8;
        *cmd_i += 1;
    } else if copylen < 136 {
        let tail = (copylen - 8) as u32;
        let code = (tail >> 5) + 54;
        let extra = tail & 31;
        commands[*cmd_i] = code | extra << 8;
        *cmd_i += 1;
        commands[*cmd_i] = 64;
        *cmd_i += 1;
    } else if copylen < 2120 {
        let tail = (copylen - 72) as u32;
        let nbits = log2_floor_non_zero(tail as u64);
        let code = nbits + 52;
        let extra = tail - (1 << nbits);
        commands[*cmd_i] = code | extra << 8;
        *cmd_i += 1;
        commands[*cmd_i] = 64;
        *cmd_i += 1;
    } else {
        let extra = (copylen - 2120) as u32;
        commands[*cmd_i] = 63 | extra << 8;
        *cmd_i += 1;
        commands[*cmd_i] = 64;
        *cmd_i += 1;
    }
}

fn emit_distance(distance: u32, commands: &mut [u32], cmd_i: &mut usize) {
    let d = distance + 3;
    let nbits = log2_floor_non_zero(d as u64) - 1;
    let prefix = (d >> nbits) & 1;
    let offset = (2 + prefix) << nbits;
    let distcode = 2 * (nbits - 1) + prefix + 80;
    let extra = d - offset;
    commands[*cmd_i] = distcode | extra << 8;
    *cmd_i += 1;
}

fn store_meta_block_header(len: u64, is_uncompressed: bool, w: &mut BitWriter<'_>) {
    let mut nibbles = 6u64;
    write_bits(w, 1, 0);
    if len <= 1 << 16 {
        nibbles = 4;
    } else if len <= 1 << 20 {
        nibbles = 5;
    }
    write_bits(w, 2, nibbles - 4);
    write_bits(w, nibbles * 4, len.wrapping_sub(1));
    write_single_bit(w, is_uncompressed);
}

/// `bug_offset0` preserves the first min_match==4 hash update in the Go source,
/// which stores offset 0 a second time instead of offset 2.
fn update_recent_hashes(
    data: &[u8],
    block_off: usize,
    ip: i32,
    base_ip: i32,
    shift: u32,
    min_match: u32,
    table: &mut [i32],
    bug_offset0: bool,
) -> i32 {
    let ip_abs = block_off + ip as usize;
    let (input_bytes, cur_off, updates) = if min_match == 4 {
        let input_bytes = load_u64(data, ip_abs - 3);
        let updates: [(u32, i32); 3] = if bug_offset0 {
            [(0, -3), (1, -2), (0, -1)]
        } else {
            [(0, -3), (1, -2), (2, -1)]
        };
        (input_bytes, 3u32, updates)
    } else {
        let input_bytes = load_u64(data, ip_abs - 5);
        let prev0 = hash_bytes_at_offset(input_bytes, 0, shift, min_match);
        table[prev0 as usize] = ip - base_ip - 5;
        let prev1 = hash_bytes_at_offset(input_bytes, 1, shift, min_match);
        table[prev1 as usize] = ip - base_ip - 4;
        let prev2 = hash_bytes_at_offset(input_bytes, 2, shift, min_match);
        table[prev2 as usize] = ip - base_ip - 3;
        let input_bytes2 = load_u64(data, ip_abs - 2);
        let cur_hash = hash_bytes_at_offset(input_bytes2, 2, shift, min_match);
        let prev3 = hash_bytes_at_offset(input_bytes2, 0, shift, min_match);
        table[prev3 as usize] = ip - base_ip - 2;
        let prev4 = hash_bytes_at_offset(input_bytes2, 1, shift, min_match);
        table[prev4 as usize] = ip - base_ip - 1;
        let candidate = base_ip + table[cur_hash as usize];
        table[cur_hash as usize] = ip - base_ip;
        return candidate;
    };
    let cur_hash = hash_bytes_at_offset(input_bytes, cur_off, shift, min_match);
    for (off, delta) in updates {
        let prev_hash = hash_bytes_at_offset(input_bytes, off, shift, min_match);
        table[prev_hash as usize] = ip - base_ip + delta;
    }
    let candidate = base_ip + table[cur_hash as usize];
    table[cur_hash as usize] = ip - base_ip;
    candidate
}

fn create_commands(
    data: &[u8],
    block_off: usize,
    block_size: u64,
    input_size: u64,
    table: &mut [i32],
    table_bits: u32,
    min_match: u32,
    literals: &mut [u8],
    commands: &mut [u32],
) -> (u64, u64) {
    let shift = 64 - table_bits;
    let ip_end = block_size as i32;
    let base_ip = -(block_off as i32);
    let mut next_emit = 0i32;
    let mut last_distance = -1i32;
    let mut lit_used = 0usize;
    let mut cmd_i = 0usize;
    if block_size >= INPUT_MARGIN {
        let len_limit = (block_size - min_match as u64).min(input_size - INPUT_MARGIN);
        let ip_limit = len_limit as i32;
        let mut ip = 1i32;
        let mut next_hash = hash1(data, block_off + ip as usize, shift, min_match);
        'scan: loop {
            let mut skip = 32u32;
            let mut next_ip = ip;
            let mut candidate;
            loop {
                let hash = next_hash;
                let bytes_between = skip >> 5;
                skip += 1;
                ip = next_ip;
                next_ip = (ip as u32).wrapping_add(bytes_between) as i32;
                if next_ip > ip_limit {
                    break 'scan;
                }
                next_hash = hash1(data, block_off + next_ip as usize, shift, min_match);
                candidate = ip - last_distance;
                let cand_abs = (candidate - base_ip) as usize;
                if is_match_abs(data, block_off + ip as usize, cand_abs, min_match)
                    && candidate < ip
                {
                    table[hash as usize] = ip - base_ip;
                } else {
                    candidate = base_ip + table[hash as usize];
                    table[hash as usize] = ip - base_ip;
                    let cand_abs = (candidate - base_ip) as usize;
                    if !is_match_abs(data, block_off + ip as usize, cand_abs, min_match) {
                        continue;
                    }
                }
                if ip - candidate > MAX_DISTANCE {
                    continue;
                }
                break;
            }
            let base = ip;
            let matched = min_match as u64
                + find_match_length(
                    &data[(candidate - base_ip) as usize + min_match as usize..],
                    &data[block_off + ip as usize + min_match as usize..],
                    (ip_end - ip) as usize - min_match as usize,
                );
            let distance = base - candidate;
            let insert = (base - next_emit) as usize;
            ip += matched as i32;
            emit_insert_len(insert as u32, commands, &mut cmd_i);
            let lit_abs = block_off + next_emit as usize;
            literals[lit_used..lit_used + insert].copy_from_slice(&data[lit_abs..lit_abs + insert]);
            lit_used += insert;
            if distance == last_distance {
                commands[cmd_i] = 64;
                cmd_i += 1;
            } else {
                emit_distance(distance as u32, commands, &mut cmd_i);
                last_distance = distance;
            }
            emit_copy_len_last_distance(matched, commands, &mut cmd_i);
            next_emit = ip;
            if ip >= ip_limit {
                break;
            }
            candidate =
                update_recent_hashes(data, block_off, ip, base_ip, shift, min_match, table, true);
            while ip - candidate <= MAX_DISTANCE
                && is_match_abs(
                    data,
                    block_off + ip as usize,
                    (candidate - base_ip) as usize,
                    min_match,
                )
            {
                let base = ip;
                let matched = min_match as u64
                    + find_match_length(
                        &data[(candidate - base_ip) as usize + min_match as usize..],
                        &data[block_off + ip as usize + min_match as usize..],
                        (ip_end - ip) as usize - min_match as usize,
                    );
                ip += matched as i32;
                last_distance = base - candidate;
                emit_copy_len(matched, commands, &mut cmd_i);
                emit_distance(last_distance as u32, commands, &mut cmd_i);
                next_emit = ip;
                if ip >= ip_limit {
                    break 'scan;
                }
                candidate = update_recent_hashes(
                    data, block_off, ip, base_ip, shift, min_match, table, false,
                );
            }
            ip += 1;
            next_hash = hash1(data, block_off + ip as usize, shift, min_match);
        }
    }
    if next_emit < ip_end {
        let insert = (ip_end - next_emit) as usize;
        emit_insert_len(insert as u32, commands, &mut cmd_i);
        let lit_abs = block_off + next_emit as usize;
        literals[lit_used..lit_used + insert].copy_from_slice(&data[lit_abs..lit_abs + insert]);
        lit_used += insert;
    }
    (lit_used as u64, cmd_i as u64)
}

fn store_commands(
    literals: &[u8],
    num_literals: u64,
    commands: &[u32],
    num_commands: u64,
    w: &mut BitWriter<'_>,
) {
    let mut lit_depths = [0u8; 256];
    let mut lit_bits = [0u16; 256];
    let mut lit_histo = [0u32; 256];
    let mut cmd_depths = [0u8; 128];
    let mut cmd_bits = [0u16; 128];
    let mut cmd_histo = [0u32; 128];
    for i in 0..num_literals as usize {
        lit_histo[literals[i] as usize] += 1;
    }
    build_and_store_huffman_tree_fast(
        &lit_histo,
        num_literals,
        8,
        &mut lit_depths,
        &mut lit_bits,
        w,
    );
    for i in 0..num_commands as usize {
        let code = commands[i] & 0xFF;
        cmd_histo[code as usize] += 1;
    }
    cmd_histo[1] += 1;
    cmd_histo[2] += 1;
    cmd_histo[64] += 1;
    cmd_histo[84] += 1;
    build_and_store_command_prefix_code(&cmd_histo, &mut cmd_depths, &mut cmd_bits, w);
    let mut lit_pos = 0usize;
    for i in 0..num_commands as usize {
        let cmd = commands[i];
        let code = (cmd & 0xFF) as usize;
        let extra = cmd >> 8;
        write_bits(w, cmd_depths[code] as u64, cmd_bits[code] as u64);
        write_bits(w, K_NUM_EXTRA_BITS[code] as u64, extra as u64);
        if code < 24 {
            let insert = K_INSERT_OFFSET[code] + extra;
            for _ in 0..insert {
                let lit = literals[lit_pos];
                lit_pos += 1;
                write_bits(
                    w,
                    lit_depths[lit as usize] as u64,
                    lit_bits[lit as usize] as u64,
                );
            }
        }
    }
}

fn should_compress(data: &[u8], block_off: usize, input_size: u64, num_literals: u64) -> bool {
    let corpus_size = input_size as f64;
    if (num_literals as f64) < MIN_RATIO * corpus_size {
        return true;
    }
    let mut literal_histo = [0u32; 256];
    let max_total_bit_cost = corpus_size * 8.0 * MIN_RATIO / SAMPLE_RATE as f64;
    let mut i = 0u64;
    while i < input_size {
        literal_histo[data[block_off + i as usize] as usize] += 1;
        i += SAMPLE_RATE;
    }
    bits_entropy(&literal_histo, 256) < max_total_bit_cost
}

fn rewind_bit_position(w: &mut BitWriter<'_>, new_pos: u64) {
    let bitpos = new_pos & 7;
    let mask = ((1u64 << bitpos) - 1) as u8;
    w.storage[(new_pos >> 3) as usize] &= mask;
    w.pos = new_pos;
}

fn emit_uncompressed_meta_block(input: &[u8], w: &mut BitWriter<'_>) {
    let input_size = input.len() as u64;
    store_meta_block_header(input_size, true, w);
    w.pos = (w.pos + 7) & !7;
    let start = (w.pos >> 3) as usize;
    w.storage[start..start + input.len()].copy_from_slice(input);
    w.pos += input_size << 3;
    w.storage[(w.pos >> 3) as usize] = 0;
}

fn compress_fragment_two_pass_impl(
    data: &[u8],
    input_size: u64,
    command_buf: &mut [u32],
    literal_buf: &mut [u8],
    table: &mut [i32],
    table_bits: u32,
    min_match: u32,
    w: &mut BitWriter<'_>,
) {
    let mut offset = 0u64;
    let mut remaining = input_size;
    while remaining > 0 {
        let block_size = remaining.min(TWO_PASS_BLOCK);
        let (num_literals, num_commands) = create_commands(
            data,
            offset as usize,
            block_size,
            remaining,
            table,
            table_bits,
            min_match,
            literal_buf,
            command_buf,
        );
        if should_compress(data, offset as usize, block_size, num_literals) {
            store_meta_block_header(block_size, false, w);
            write_bits(w, 13, 0);
            store_commands(literal_buf, num_literals, command_buf, num_commands, w);
        } else {
            emit_uncompressed_meta_block(
                &data[offset as usize..offset as usize + block_size as usize],
                w,
            );
        }
        offset += block_size;
        remaining -= block_size;
    }
}

fn compress_fragment_two_pass(
    data: &[u8],
    input_size: u64,
    is_last: bool,
    command_buf: &mut [u32],
    literal_buf: &mut [u8],
    table: &mut [i32],
    table_size: u64,
    w: &mut BitWriter<'_>,
) {
    let initial = w.pos;
    let table_bits = log2_floor_non_zero(table_size);
    let min_match = if table_bits <= 15 { 4 } else { 6 };
    compress_fragment_two_pass_impl(
        data,
        input_size,
        command_buf,
        literal_buf,
        table,
        table_bits,
        min_match,
        w,
    );
    if w.pos - initial > 31 + (input_size << 3) {
        rewind_bit_position(w, initial);
        emit_uncompressed_meta_block(&data[..input_size as usize], w);
    }
    if is_last {
        write_bits(w, 1, 1);
        write_bits(w, 1, 1);
        w.pos = (w.pos + 7) & !7;
    }
}

/// Compress `src` with the same bytes as Go `brotli.EncodeFast`.
pub(crate) fn encode_fast(src: &[u8]) -> Vec<u8> {
    let block_size = (src.len() as u64).min(BLOCK_LIMIT) as usize;
    let scratch = block_size.min(TWO_PASS_BLOCK as usize);
    let mut commands = vec![0u32; scratch];
    let mut literals = vec![0u8; scratch];
    let mut storage = vec![0u8; 2 * block_size + 503];
    let table_len = hash_table_size(MAX_HASH_TABLE_SIZE, block_size as u64) as usize;
    let mut table = vec![0i32; table_len];
    let (mut pending, mut pending_bits) = encode_window_bits(WINDOW_BITS);
    let mut dst = Vec::new();
    let mut rest = src;
    loop {
        let size = (rest.len() as u64).min(BLOCK_LIMIT);
        let last = size == rest.len() as u64;
        storage[0] = pending as u8;
        storage[1] = (pending >> 8) as u8;
        let nbytes = {
            let mut w = BitWriter {
                storage: &mut storage,
                pos: pending_bits as u64,
            };
            let table_size = hash_table_size(MAX_HASH_TABLE_SIZE, size);
            compress_fragment_two_pass(
                rest,
                size,
                last,
                &mut commands,
                &mut literals,
                &mut table,
                table_size,
                &mut w,
            );
            let nbytes = (w.pos / 8) as usize;
            pending_bits = (w.pos % 8) as u8;
            nbytes
        };
        dst.extend_from_slice(&storage[..nbytes]);
        if last {
            return dst;
        }
        pending = storage[nbytes] as u16;
        rest = &rest[size as usize..];
        table.fill(0);
    }
}
