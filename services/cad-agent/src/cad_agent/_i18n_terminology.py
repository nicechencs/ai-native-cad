"""Generated from locales/ by scripts/codegen/sync_i18n_catalog.py --write.

Alias keys include preferred terms and use NFKC, casefolding, and collapsed whitespace.
"""

SUPPORTED_LOCALES = ('en', 'zh-CN', 'ja', 'de')

TERMINOLOGY_CONCEPTS = {
    'fillet': {
        'terms': {
            'en': {
                'preferred': 'Fillet',
                'aliases': ['rounded corner', 'rounded edge', 'edge rounding'],
            },
            'zh-CN': {
                'preferred': '圆角',
                'aliases': ['倒圆角', '倒圆'],
            },
            'ja': {
                'preferred': 'フィレット',
                'aliases': ['丸み', 'R付け'],
            },
            'de': {
                'preferred': 'Verrundung',
                'aliases': ['Abrundung', 'Kantenrundung'],
            },
        },
    },
    'chamfer': {
        'terms': {
            'en': {
                'preferred': 'Chamfer',
                'aliases': ['bevel'],
            },
            'zh-CN': {
                'preferred': '倒角',
                'aliases': ['斜角'],
            },
            'ja': {
                'preferred': '面取り',
                'aliases': ['C面取り'],
            },
            'de': {
                'preferred': 'Fase',
                'aliases': ['Anfasung', 'Abschrägung'],
            },
        },
    },
    'extrude': {
        'terms': {
            'en': {
                'preferred': 'Extrude',
                'aliases': ['extrusion'],
            },
            'zh-CN': {
                'preferred': '拉伸',
                'aliases': ['拉伸成形'],
            },
            'ja': {
                'preferred': '押し出し',
                'aliases': ['押出し'],
            },
            'de': {
                'preferred': 'Extrusion',
                'aliases': ['Extrudieren', 'Austragung'],
            },
        },
    },
    'revolve': {
        'terms': {
            'en': {
                'preferred': 'Revolve',
                'aliases': ['revolved feature'],
            },
            'zh-CN': {
                'preferred': '旋转成形',
                'aliases': ['回转成形', '旋转'],
            },
            'ja': {
                'preferred': '回転',
                'aliases': ['回転フィーチャー'],
            },
            'de': {
                'preferred': 'Rotation',
                'aliases': ['Drehkörper', 'Rotationskörper', 'Drehen'],
            },
        },
    },
    'sweep': {
        'terms': {
            'en': {
                'preferred': 'Sweep',
                'aliases': ['swept feature'],
            },
            'zh-CN': {
                'preferred': '扫掠',
                'aliases': ['路径扫掠'],
            },
            'ja': {
                'preferred': 'スイープ',
                'aliases': ['スイープ形状'],
            },
            'de': {
                'preferred': 'Pfadaustragung',
                'aliases': ['Austragung entlang eines Pfads', 'Austragen'],
            },
        },
    },
    'loft': {
        'terms': {
            'en': {
                'preferred': 'Loft',
                'aliases': ['lofted feature'],
            },
            'zh-CN': {
                'preferred': '放样',
                'aliases': ['截面放样'],
            },
            'ja': {
                'preferred': 'ロフト',
                'aliases': ['断面ロフト'],
            },
            'de': {
                'preferred': 'Profilaustragung',
                'aliases': ['Loft', 'Übergang zwischen Profilen', 'Ausformen'],
            },
        },
    },
    'shell': {
        'terms': {
            'en': {
                'preferred': 'Shell',
                'aliases': ['hollow out'],
            },
            'zh-CN': {
                'preferred': '抽壳',
                'aliases': ['抽空'],
            },
            'ja': {
                'preferred': 'シェル',
                'aliases': ['中空化'],
            },
            'de': {
                'preferred': 'Aushöhlung',
                'aliases': ['Schalenfunktion'],
            },
        },
    },
    'draft': {
        'terms': {
            'en': {
                'preferred': 'Draft',
                'aliases': ['draft angle'],
            },
            'zh-CN': {
                'preferred': '拔模',
                'aliases': ['拔模斜度'],
            },
            'ja': {
                'preferred': '抜き勾配',
                'aliases': ['抜き角'],
            },
            'de': {
                'preferred': 'Formschräge',
                'aliases': ['Entformungsschräge'],
            },
        },
    },
    'hole': {
        'terms': {
            'en': {
                'preferred': 'Hole',
                'aliases': ['bore'],
            },
            'zh-CN': {
                'preferred': '孔',
                'aliases': ['钻孔'],
            },
            'ja': {
                'preferred': '穴',
                'aliases': ['穴あけ'],
            },
            'de': {
                'preferred': 'Bohrung',
                'aliases': ['Loch'],
            },
        },
    },
    'through_hole': {
        'terms': {
            'en': {
                'preferred': 'Through hole',
                'aliases': ['through-hole'],
            },
            'zh-CN': {
                'preferred': '通孔',
                'aliases': ['贯通孔'],
            },
            'ja': {
                'preferred': '貫通穴',
                'aliases': ['通し穴'],
            },
            'de': {
                'preferred': 'Durchgangsbohrung',
                'aliases': ['Durchgangsloch'],
            },
        },
    },
    'counterbore': {
        'terms': {
            'en': {
                'preferred': 'Counterbore',
                'aliases': ['flat-bottom recess'],
            },
            'zh-CN': {
                'preferred': '圆柱沉孔',
                'aliases': ['柱形沉孔', '平底沉孔', '沉头孔'],
            },
            'ja': {
                'preferred': '円筒座ぐり',
                'aliases': ['平座ぐり', '円筒ザグリ', '座ぐり', 'ざぐり', 'ざぐり穴', 'ザグリ'],
            },
            'de': {
                'preferred': 'Zylindersenkung',
                'aliases': ['Flachsenkung', 'Senkung', 'Senkbohrung', 'Senkbohrungen'],
            },
        },
    },
    'countersink': {
        'terms': {
            'en': {
                'preferred': 'Countersink',
                'aliases': ['conical recess'],
            },
            'zh-CN': {
                'preferred': '锥形沉孔',
                'aliases': ['锥面沉孔', '锥形沉头孔', '埋头孔'],
            },
            'ja': {
                'preferred': '皿座ぐり',
                'aliases': ['皿ざぐり', '円すい座ぐり', '皿穴'],
            },
            'de': {
                'preferred': 'Kegelsenkung',
                'aliases': ['Senkkopfbohrung', 'Senkloch'],
            },
        },
    },
    'tapped_hole': {
        'terms': {
            'en': {
                'preferred': 'Tapped hole',
                'aliases': ['threaded hole'],
            },
            'zh-CN': {
                'preferred': '螺纹孔',
                'aliases': ['攻丝孔', '内螺纹孔'],
            },
            'ja': {
                'preferred': 'タップ穴',
                'aliases': ['ねじ穴'],
            },
            'de': {
                'preferred': 'Gewindebohrung',
                'aliases': ['Gewindeloch'],
            },
        },
    },
    'datum': {
        'terms': {
            'en': {
                'preferred': 'Datum',
                'aliases': ['geometric datum'],
            },
            'zh-CN': {
                'preferred': '基准',
                'aliases': ['几何基准'],
            },
            'ja': {
                'preferred': 'データム',
                'aliases': ['幾何基準'],
            },
            'de': {
                'preferred': 'Bezug',
                'aliases': ['geometrischer Bezug'],
            },
        },
    },
    'datum_point': {
        'terms': {
            'en': {
                'preferred': 'Datum point',
                'aliases': ['reference point'],
            },
            'zh-CN': {
                'preferred': '基准点',
                'aliases': ['参考点'],
            },
            'ja': {
                'preferred': '基準点',
                'aliases': ['参照点'],
            },
            'de': {
                'preferred': 'Bezugspunkt',
                'aliases': ['Referenzpunkt'],
            },
        },
    },
    'datum_plane': {
        'terms': {
            'en': {
                'preferred': 'Datum plane',
                'aliases': ['reference plane'],
            },
            'zh-CN': {
                'preferred': '基准平面',
                'aliases': ['基准面', '参考面'],
            },
            'ja': {
                'preferred': '基準平面',
                'aliases': ['基準面'],
            },
            'de': {
                'preferred': 'Bezugsebene',
                'aliases': ['Referenzebene'],
            },
        },
    },
    'datum_frame': {
        'terms': {
            'en': {
                'preferred': 'Datum coordinate system',
                'aliases': ['reference coordinate system', 'datum CSYS', 'Datum frame'],
            },
            'zh-CN': {
                'preferred': '基准坐标系',
                'aliases': ['参考坐标系'],
            },
            'ja': {
                'preferred': '基準座標系',
                'aliases': ['参照座標系'],
            },
            'de': {
                'preferred': 'Bezugskoordinatensystem',
                'aliases': ['Referenzkoordinatensystem', 'Bezugssystem'],
            },
        },
    },
    'sketch': {
        'terms': {
            'en': {
                'preferred': 'Sketch',
                'aliases': ['profile sketch'],
            },
            'zh-CN': {
                'preferred': '草图',
                'aliases': ['轮廓草图'],
            },
            'ja': {
                'preferred': 'スケッチ',
                'aliases': ['断面スケッチ'],
            },
            'de': {
                'preferred': 'Skizze',
                'aliases': ['Profilskizze'],
            },
        },
    },
    'wall_thickness': {
        'terms': {
            'en': {
                'preferred': 'Wall thickness',
                'aliases': ['shell thickness'],
            },
            'zh-CN': {
                'preferred': '壁厚',
                'aliases': ['壁厚度'],
            },
            'ja': {
                'preferred': '肉厚',
                'aliases': ['壁厚'],
            },
            'de': {
                'preferred': 'Wandstärke',
                'aliases': ['Wanddicke'],
            },
        },
    },
    'spur_gear': {
        'terms': {
            'en': {
                'preferred': 'Spur gear',
                'aliases': ['straight-tooth gear'],
            },
            'zh-CN': {
                'preferred': '直齿圆柱齿轮',
                'aliases': ['直齿轮'],
            },
            'ja': {
                'preferred': '平歯車',
                'aliases': ['平歯ギヤ'],
            },
            'de': {
                'preferred': 'geradverzahntes Stirnrad',
                'aliases': ['Stirnrad mit Geradverzahnung'],
            },
        },
    },
    'helical_gear': {
        'terms': {
            'en': {
                'preferred': 'Helical gear',
                'aliases': ['helical-tooth gear'],
            },
            'zh-CN': {
                'preferred': '斜齿圆柱齿轮',
                'aliases': ['斜齿轮'],
            },
            'ja': {
                'preferred': 'はすば歯車',
                'aliases': ['ヘリカルギヤ'],
            },
            'de': {
                'preferred': 'schrägverzahntes Stirnrad',
                'aliases': ['Schrägzahnrad'],
            },
        },
    },
    'keyway': {
        'terms': {
            'en': {
                'preferred': 'Keyway',
                'aliases': ['key slot'],
            },
            'zh-CN': {
                'preferred': '键槽',
                'aliases': ['平键槽'],
            },
            'ja': {
                'preferred': 'キー溝',
                'aliases': ['キーみぞ'],
            },
            'de': {
                'preferred': 'Passfedernut',
                'aliases': ['Keilnut'],
            },
        },
    },
    'helical_spring': {
        'terms': {
            'en': {
                'preferred': 'Helical spring',
                'aliases': ['coil spring'],
            },
            'zh-CN': {
                'preferred': '螺旋弹簧',
                'aliases': ['螺旋形弹簧'],
            },
            'ja': {
                'preferred': 'コイルばね',
                'aliases': ['つる巻ばね'],
            },
            'de': {
                'preferred': 'Schraubenfeder',
                'aliases': ['Wendelfeder'],
            },
        },
    },
    'sheet_metal': {
        'terms': {
            'en': {
                'preferred': 'Sheet metal',
                'aliases': ['sheet-metal part'],
            },
            'zh-CN': {
                'preferred': '钣金',
                'aliases': ['钣金件'],
            },
            'ja': {
                'preferred': '板金',
                'aliases': ['板金部品'],
            },
            'de': {
                'preferred': 'Blech',
                'aliases': ['Blechteil'],
            },
        },
    },
    'flange': {
        'terms': {
            'en': {
                'preferred': 'Flange',
                'aliases': ['flanged edge'],
            },
            'zh-CN': {
                'preferred': '翻边',
                'aliases': ['法兰', '凸缘'],
            },
            'ja': {
                'preferred': 'フランジ',
                'aliases': ['折り曲げ縁'],
            },
            'de': {
                'preferred': 'Flansch',
                'aliases': ['Blechlasche'],
            },
        },
    },
    'tolerance': {
        'terms': {
            'en': {
                'preferred': 'Tolerance',
                'aliases': ['permissible deviation'],
            },
            'zh-CN': {
                'preferred': '公差',
                'aliases': ['允许偏差'],
            },
            'ja': {
                'preferred': '公差',
                'aliases': ['許容差'],
            },
            'de': {
                'preferred': 'Toleranz',
                'aliases': ['zulässige Abweichung'],
            },
        },
    },
    'roughness': {
        'terms': {
            'en': {
                'preferred': 'Surface roughness',
                'aliases': ['roughness'],
            },
            'zh-CN': {
                'preferred': '表面粗糙度',
                'aliases': ['粗糙度'],
            },
            'ja': {
                'preferred': '表面粗さ',
                'aliases': ['粗さ'],
            },
            'de': {
                'preferred': 'Oberflächenrauheit',
                'aliases': ['Rauheit'],
            },
        },
    },
    'assembly': {
        'terms': {
            'en': {
                'preferred': 'Assembly',
                'aliases': ['assembly model'],
            },
            'zh-CN': {
                'preferred': '装配体',
                'aliases': ['装配模型'],
            },
            'ja': {
                'preferred': 'アセンブリ',
                'aliases': ['組立品'],
            },
            'de': {
                'preferred': 'Baugruppe',
                'aliases': ['Baugruppenmodell'],
            },
        },
    },
    'mate': {
        'terms': {
            'en': {
                'preferred': 'Mate',
                'aliases': ['assembly constraint'],
            },
            'zh-CN': {
                'preferred': '配合',
                'aliases': ['装配约束'],
            },
            'ja': {
                'preferred': '合致',
                'aliases': ['アセンブリ拘束'],
            },
            'de': {
                'preferred': 'Verknüpfung',
                'aliases': ['Baugruppenabhängigkeit'],
            },
        },
    },
    'material': {
        'terms': {
            'en': {
                'preferred': 'Material',
                'aliases': ['engineering material'],
            },
            'zh-CN': {
                'preferred': '材料',
                'aliases': ['工程材料'],
            },
            'ja': {
                'preferred': '材料',
                'aliases': ['材質'],
            },
            'de': {
                'preferred': 'Werkstoff',
                'aliases': ['Material'],
            },
        },
    },
    'unit_mm': {
        'terms': {
            'en': {
                'preferred': 'millimetre',
                'aliases': ['millimeter', 'mm'],
            },
            'zh-CN': {
                'preferred': '毫米',
                'aliases': ['公厘', 'mm'],
            },
            'ja': {
                'preferred': 'ミリメートル',
                'aliases': ['ミリ', 'mm'],
            },
            'de': {
                'preferred': 'Millimeter',
                'aliases': ['mm'],
            },
        },
    },
    'unit_cm': {
        'terms': {
            'en': {
                'preferred': 'centimetre',
                'aliases': ['centimeter', 'cm'],
            },
            'zh-CN': {
                'preferred': '厘米',
                'aliases': ['公分', 'cm'],
            },
            'ja': {
                'preferred': 'センチメートル',
                'aliases': ['センチ', 'cm'],
            },
            'de': {
                'preferred': 'Zentimeter',
                'aliases': ['cm'],
            },
        },
    },
    'unit_m': {
        'terms': {
            'en': {
                'preferred': 'metre',
                'aliases': ['meter', 'm'],
            },
            'zh-CN': {
                'preferred': '米',
                'aliases': ['公尺', 'm'],
            },
            'ja': {
                'preferred': 'メートル',
                'aliases': ['m'],
            },
            'de': {
                'preferred': 'Meter',
                'aliases': ['m'],
            },
        },
    },
    'unit_deg': {
        'terms': {
            'en': {
                'preferred': 'degree',
                'aliases': ['deg', '°'],
            },
            'zh-CN': {
                'preferred': '度',
                'aliases': ['角度单位', 'deg', '°'],
            },
            'ja': {
                'preferred': '度',
                'aliases': ['角度の度', 'deg', '°'],
            },
            'de': {
                'preferred': 'Grad',
                'aliases': ['Winkelgrad', 'deg', '°'],
            },
        },
    },
}

CONCEPT_ALIASES_BY_LOCALE = {
    'en': {
        'assembly': 'assembly',
        'assembly model': 'assembly',
        'chamfer': 'chamfer',
        'bevel': 'chamfer',
        'counterbore': 'counterbore',
        'flat-bottom recess': 'counterbore',
        'countersink': 'countersink',
        'conical recess': 'countersink',
        'datum': 'datum',
        'geometric datum': 'datum',
        'datum coordinate system': 'datum_frame',
        'reference coordinate system': 'datum_frame',
        'datum csys': 'datum_frame',
        'datum frame': 'datum_frame',
        'datum plane': 'datum_plane',
        'reference plane': 'datum_plane',
        'datum point': 'datum_point',
        'reference point': 'datum_point',
        'draft': 'draft',
        'draft angle': 'draft',
        'extrude': 'extrude',
        'extrusion': 'extrude',
        'fillet': 'fillet',
        'rounded corner': 'fillet',
        'rounded edge': 'fillet',
        'edge rounding': 'fillet',
        'flange': 'flange',
        'flanged edge': 'flange',
        'helical gear': 'helical_gear',
        'helical-tooth gear': 'helical_gear',
        'helical spring': 'helical_spring',
        'coil spring': 'helical_spring',
        'hole': 'hole',
        'bore': 'hole',
        'keyway': 'keyway',
        'key slot': 'keyway',
        'loft': 'loft',
        'lofted feature': 'loft',
        'mate': 'mate',
        'assembly constraint': 'mate',
        'material': 'material',
        'engineering material': 'material',
        'revolve': 'revolve',
        'revolved feature': 'revolve',
        'surface roughness': 'roughness',
        'roughness': 'roughness',
        'sheet metal': 'sheet_metal',
        'sheet-metal part': 'sheet_metal',
        'shell': 'shell',
        'hollow out': 'shell',
        'sketch': 'sketch',
        'profile sketch': 'sketch',
        'spur gear': 'spur_gear',
        'straight-tooth gear': 'spur_gear',
        'sweep': 'sweep',
        'swept feature': 'sweep',
        'tapped hole': 'tapped_hole',
        'threaded hole': 'tapped_hole',
        'through hole': 'through_hole',
        'through-hole': 'through_hole',
        'tolerance': 'tolerance',
        'permissible deviation': 'tolerance',
        'centimetre': 'unit_cm',
        'centimeter': 'unit_cm',
        'cm': 'unit_cm',
        'degree': 'unit_deg',
        'deg': 'unit_deg',
        '°': 'unit_deg',
        'metre': 'unit_m',
        'meter': 'unit_m',
        'm': 'unit_m',
        'millimetre': 'unit_mm',
        'millimeter': 'unit_mm',
        'mm': 'unit_mm',
        'wall thickness': 'wall_thickness',
        'shell thickness': 'wall_thickness',
    },
    'zh-CN': {
        '装配体': 'assembly',
        '装配模型': 'assembly',
        '倒角': 'chamfer',
        '斜角': 'chamfer',
        '圆柱沉孔': 'counterbore',
        '柱形沉孔': 'counterbore',
        '平底沉孔': 'counterbore',
        '沉头孔': 'counterbore',
        '锥形沉孔': 'countersink',
        '锥面沉孔': 'countersink',
        '锥形沉头孔': 'countersink',
        '埋头孔': 'countersink',
        '基准': 'datum',
        '几何基准': 'datum',
        '基准坐标系': 'datum_frame',
        '参考坐标系': 'datum_frame',
        '基准平面': 'datum_plane',
        '基准面': 'datum_plane',
        '参考面': 'datum_plane',
        '基准点': 'datum_point',
        '参考点': 'datum_point',
        '拔模': 'draft',
        '拔模斜度': 'draft',
        '拉伸': 'extrude',
        '拉伸成形': 'extrude',
        '圆角': 'fillet',
        '倒圆角': 'fillet',
        '倒圆': 'fillet',
        '翻边': 'flange',
        '法兰': 'flange',
        '凸缘': 'flange',
        '斜齿圆柱齿轮': 'helical_gear',
        '斜齿轮': 'helical_gear',
        '螺旋弹簧': 'helical_spring',
        '螺旋形弹簧': 'helical_spring',
        '孔': 'hole',
        '钻孔': 'hole',
        '键槽': 'keyway',
        '平键槽': 'keyway',
        '放样': 'loft',
        '截面放样': 'loft',
        '配合': 'mate',
        '装配约束': 'mate',
        '材料': 'material',
        '工程材料': 'material',
        '旋转成形': 'revolve',
        '回转成形': 'revolve',
        '旋转': 'revolve',
        '表面粗糙度': 'roughness',
        '粗糙度': 'roughness',
        '钣金': 'sheet_metal',
        '钣金件': 'sheet_metal',
        '抽壳': 'shell',
        '抽空': 'shell',
        '草图': 'sketch',
        '轮廓草图': 'sketch',
        '直齿圆柱齿轮': 'spur_gear',
        '直齿轮': 'spur_gear',
        '扫掠': 'sweep',
        '路径扫掠': 'sweep',
        '螺纹孔': 'tapped_hole',
        '攻丝孔': 'tapped_hole',
        '内螺纹孔': 'tapped_hole',
        '通孔': 'through_hole',
        '贯通孔': 'through_hole',
        '公差': 'tolerance',
        '允许偏差': 'tolerance',
        '厘米': 'unit_cm',
        '公分': 'unit_cm',
        'cm': 'unit_cm',
        '度': 'unit_deg',
        '角度单位': 'unit_deg',
        'deg': 'unit_deg',
        '°': 'unit_deg',
        '米': 'unit_m',
        '公尺': 'unit_m',
        'm': 'unit_m',
        '毫米': 'unit_mm',
        '公厘': 'unit_mm',
        'mm': 'unit_mm',
        '壁厚': 'wall_thickness',
        '壁厚度': 'wall_thickness',
    },
    'ja': {
        'アセンブリ': 'assembly',
        '組立品': 'assembly',
        '面取り': 'chamfer',
        'c面取り': 'chamfer',
        '円筒座ぐり': 'counterbore',
        '平座ぐり': 'counterbore',
        '円筒ザグリ': 'counterbore',
        '座ぐり': 'counterbore',
        'ざぐり': 'counterbore',
        'ざぐり穴': 'counterbore',
        'ザグリ': 'counterbore',
        '皿座ぐり': 'countersink',
        '皿ざぐり': 'countersink',
        '円すい座ぐり': 'countersink',
        '皿穴': 'countersink',
        'データム': 'datum',
        '幾何基準': 'datum',
        '基準座標系': 'datum_frame',
        '参照座標系': 'datum_frame',
        '基準平面': 'datum_plane',
        '基準面': 'datum_plane',
        '基準点': 'datum_point',
        '参照点': 'datum_point',
        '抜き勾配': 'draft',
        '抜き角': 'draft',
        '押し出し': 'extrude',
        '押出し': 'extrude',
        'フィレット': 'fillet',
        '丸み': 'fillet',
        'r付け': 'fillet',
        'フランジ': 'flange',
        '折り曲げ縁': 'flange',
        'はすば歯車': 'helical_gear',
        'ヘリカルギヤ': 'helical_gear',
        'コイルばね': 'helical_spring',
        'つる巻ばね': 'helical_spring',
        '穴': 'hole',
        '穴あけ': 'hole',
        'キー溝': 'keyway',
        'キーみぞ': 'keyway',
        'ロフト': 'loft',
        '断面ロフト': 'loft',
        '合致': 'mate',
        'アセンブリ拘束': 'mate',
        '材料': 'material',
        '材質': 'material',
        '回転': 'revolve',
        '回転フィーチャー': 'revolve',
        '表面粗さ': 'roughness',
        '粗さ': 'roughness',
        '板金': 'sheet_metal',
        '板金部品': 'sheet_metal',
        'シェル': 'shell',
        '中空化': 'shell',
        'スケッチ': 'sketch',
        '断面スケッチ': 'sketch',
        '平歯車': 'spur_gear',
        '平歯ギヤ': 'spur_gear',
        'スイープ': 'sweep',
        'スイープ形状': 'sweep',
        'タップ穴': 'tapped_hole',
        'ねじ穴': 'tapped_hole',
        '貫通穴': 'through_hole',
        '通し穴': 'through_hole',
        '公差': 'tolerance',
        '許容差': 'tolerance',
        'センチメートル': 'unit_cm',
        'センチ': 'unit_cm',
        'cm': 'unit_cm',
        '度': 'unit_deg',
        '角度の度': 'unit_deg',
        'deg': 'unit_deg',
        '°': 'unit_deg',
        'メートル': 'unit_m',
        'm': 'unit_m',
        'ミリメートル': 'unit_mm',
        'ミリ': 'unit_mm',
        'mm': 'unit_mm',
        '肉厚': 'wall_thickness',
        '壁厚': 'wall_thickness',
    },
    'de': {
        'baugruppe': 'assembly',
        'baugruppenmodell': 'assembly',
        'fase': 'chamfer',
        'anfasung': 'chamfer',
        'abschrägung': 'chamfer',
        'zylindersenkung': 'counterbore',
        'flachsenkung': 'counterbore',
        'senkung': 'counterbore',
        'senkbohrung': 'counterbore',
        'senkbohrungen': 'counterbore',
        'kegelsenkung': 'countersink',
        'senkkopfbohrung': 'countersink',
        'senkloch': 'countersink',
        'bezug': 'datum',
        'geometrischer bezug': 'datum',
        'bezugskoordinatensystem': 'datum_frame',
        'referenzkoordinatensystem': 'datum_frame',
        'bezugssystem': 'datum_frame',
        'bezugsebene': 'datum_plane',
        'referenzebene': 'datum_plane',
        'bezugspunkt': 'datum_point',
        'referenzpunkt': 'datum_point',
        'formschräge': 'draft',
        'entformungsschräge': 'draft',
        'extrusion': 'extrude',
        'extrudieren': 'extrude',
        'austragung': 'extrude',
        'verrundung': 'fillet',
        'abrundung': 'fillet',
        'kantenrundung': 'fillet',
        'flansch': 'flange',
        'blechlasche': 'flange',
        'schrägverzahntes stirnrad': 'helical_gear',
        'schrägzahnrad': 'helical_gear',
        'schraubenfeder': 'helical_spring',
        'wendelfeder': 'helical_spring',
        'bohrung': 'hole',
        'loch': 'hole',
        'passfedernut': 'keyway',
        'keilnut': 'keyway',
        'profilaustragung': 'loft',
        'loft': 'loft',
        'übergang zwischen profilen': 'loft',
        'ausformen': 'loft',
        'verknüpfung': 'mate',
        'baugruppenabhängigkeit': 'mate',
        'werkstoff': 'material',
        'material': 'material',
        'rotation': 'revolve',
        'drehkörper': 'revolve',
        'rotationskörper': 'revolve',
        'drehen': 'revolve',
        'oberflächenrauheit': 'roughness',
        'rauheit': 'roughness',
        'blech': 'sheet_metal',
        'blechteil': 'sheet_metal',
        'aushöhlung': 'shell',
        'schalenfunktion': 'shell',
        'skizze': 'sketch',
        'profilskizze': 'sketch',
        'geradverzahntes stirnrad': 'spur_gear',
        'stirnrad mit geradverzahnung': 'spur_gear',
        'pfadaustragung': 'sweep',
        'austragung entlang eines pfads': 'sweep',
        'austragen': 'sweep',
        'gewindebohrung': 'tapped_hole',
        'gewindeloch': 'tapped_hole',
        'durchgangsbohrung': 'through_hole',
        'durchgangsloch': 'through_hole',
        'toleranz': 'tolerance',
        'zulässige abweichung': 'tolerance',
        'zentimeter': 'unit_cm',
        'cm': 'unit_cm',
        'grad': 'unit_deg',
        'winkelgrad': 'unit_deg',
        'deg': 'unit_deg',
        '°': 'unit_deg',
        'meter': 'unit_m',
        'm': 'unit_m',
        'millimeter': 'unit_mm',
        'mm': 'unit_mm',
        'wandstärke': 'wall_thickness',
        'wanddicke': 'wall_thickness',
    },
}
