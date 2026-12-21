/* One source for the breadboard build: the page's 3D model, map and wiring list all read this.
   Holes are column + row on an 830-point board (rows 1 to 63; columns a to e below the
   trench, f to j above it). Rails: T+ and T- run beside column j, B- beside column a.
   Check it with: node ../check_build.js */
const BUILD = {
  parts: [
    // DevKitC-1 left header (J1), USB end at row 1. The other header only holds the board.
    {id:'ESP32', kind:'esp', pins:{GND:'h1','5V':'h2',14:'h3',13:'h4',12:'h5',11:'h6',10:'h7',9:'h8',46:'h9',3:'h10',8:'h11',18:'h12',17:'h13',16:'h14',15:'h15',7:'h16',6:'h17',5:'h18',4:'h19',RST:'h20',V33A:'h21',V33:'h22'}},
    {id:'Codec', kind:'codec', pins:{GND2:'c27',0:'c28',1:'c29',2:'c30',3:'c31',4:'c32',5:'c33',6:'c34',7:'c35',8:'c36',9:'c37',10:'c38',11:'c39',12:'c40',VIN:'g27',GND:'g28',V33:'g29',23:'g30',22:'g31',21:'g32',20:'g33',19:'g34',18:'g35',17:'g36',16:'g37',15:'g38',14:'g39',13:'g40',LINEIN:'h43',LINEOUT:'h45'}},
    {id:'R1', kind:'res', value:'220 Ω', use:'Limits the heartbeat pin current', pins:{1:'c41',2:'c43'}},
    {id:'C1', kind:'cap', value:'10 µF', use:'Passes only a changing heartbeat', pins:{plus:'d43',minus:'d44'}},
    {id:'D1', kind:'dio', value:'1N4148', use:'Heartbeat rectifier', pins:{A:'B-44',K:'a44'}},
    {id:'D2', kind:'dio', value:'1N4148', use:'Heartbeat rectifier', pins:{A:'c44',K:'c45'}},
    {id:'C2', kind:'cap', value:'10 µF', use:'Holds PTT on between heartbeats', pins:{plus:'a45',minus:'B-45'}},
    {id:'R2', kind:'res', value:'47 kΩ', use:'Drains C2 so PTT releases', pins:{1:'b45',2:'B-47'}},
    {id:'R3', kind:'res', value:'4.7 kΩ', use:'Transistor base', pins:{1:'d45',2:'d47'}},
    {id:'Q1', kind:'npn', value:'2N3904', use:'Heartbeat switch', pins:{E:'c46',B:'c47',C:'c48'}},
    {id:'R4', kind:'res', value:'330 Ω', use:'Optocoupler LED current', pins:{1:'c49',2:'c50'}},
    {id:'R5', kind:'res', value:'10 kΩ', use:'Holds PTT enable low during reset', pins:{1:'b49',2:'B-49'}},
    {id:'U1', kind:'opto', value:'HCPL-817', use:'Isolated PTT switch', pins:{A:'e50',K:'e51',E:'f51',C:'f50'}},
    {id:'C3', kind:'cap', value:'10 µF', use:'Blocks DC on receive audio', pins:{plus:'h52',minus:'h53'}},
    {id:'R6', kind:'res', value:'1 kΩ', use:'Receive attenuator, radio side', pins:{1:'i53',2:'i54'}},
    {id:'T1', kind:'xfmr', value:'600:600', use:'Receive audio isolation', pins:{p1:'g54',p2:'g56',s1:'d54',s2:'d56'}},
    {id:'R7', kind:'res', value:'1 kΩ', use:'Receive attenuator, node side', pins:{1:'c54',2:'c56'}},
    {id:'RV1', kind:'trim', value:'10 kΩ trimmer', use:'Receive level', pins:{1:'f42',w:'f43',2:'f44'}},
    {id:'RV2', kind:'trim', value:'10 kΩ trimmer', use:'Transmit level', pins:{1:'f45',w:'f46',2:'f47'}},
    {id:'R8', kind:'res', value:'4.7 kΩ', use:'Transmit attenuator, node side', pins:{1:'c58',2:'c60'}},
    {id:'T2', kind:'xfmr', value:'600:600', use:'Transmit audio isolation', pins:{p1:'d60',p2:'d62',s1:'g60',s2:'g62'}},
    {id:'R9', kind:'res', value:'100 Ω', use:'Transmit attenuator, radio side', pins:{1:'h60',2:'h62'}},
    {id:'C4', kind:'cap', value:'10 µF', use:'Blocks the radio’s microphone voltage', pins:{plus:'i61',minus:'i60'}},
    {id:'Cable', kind:'cable', pins:{PTT:'j50',GND:'j51',RX:'j52',MIC:'j61'}}
  ],
  wires: [ // [from, to, group, what it does, 1 = short bare link]
    ['j22','T+22','power','3.3 V to the top + rail'],
    ['T+29','h29','power','3.3 V to codec pin 3.3V'],
    ['j1','T-1','gnd','ESP32 ground to the top − rail'],
    ['T-28','h28','gnd','Ground to codec pin GND'],
    ['T-41','B-41','gnd','Top − rail to the bottom − rail'],
    ['j19','j30','digital','GPIO4 to codec 23, master clock'],
    ['j18','j32','digital','GPIO5 to codec 21, bit clock'],
    ['j17','j33','digital','GPIO6 to codec 20, frame clock'],
    ['j16','a35','digital','GPIO7 to codec 7, audio out'],
    ['j15','a36','digital','GPIO15 to codec 8, audio in'],
    ['j14','j35','digital','GPIO16 to codec 18, SDA'],
    ['j13','j34','digital','GPIO17 to codec 19, SCL'],
    ['j6','a41','ptt','GPIO11 to R1, heartbeat'],
    ['j7','a49','ptt','GPIO10 to R4, PTT enable'],
    ['a48','a51','ptt','Q1 collector to the optocoupler'],
    ['h44','T-44','gnd','RV1 to ground'],
    ['h47','T-47','gnd','RV2 to ground'],
    ['a54','h42','audio','T1 to RV1, receive audio'],
    ['h46','a58','audio','RV2 to R8, transmit audio'],
    ['a46','B-46','gnd','Q1 emitter to ground',1],
    ['a56','B-56','gnd','T1 to ground',1],
    ['a62','B-62','gnd','T2 to ground',1],
    ['i51','i56','rgnd','Radio ground link',1],
    ['j56','j62','rgnd','Radio ground link',1]
  ],
  // What the schematic says must be joined. The check compares this with the holes.
  nets: {
    V33:['ESP32.V33','Codec.V33'],
    GND:['ESP32.GND','Codec.GND','D1.A','C2.minus','R2.2','Q1.E','R5.2','T1.s2','R7.2','RV1.2','RV2.2','T2.p2'],
    MCLK:['ESP32.4','Codec.23'], BCLK:['ESP32.5','Codec.21'], LRCLK:['ESP32.6','Codec.20'],
    I2S_OUT:['ESP32.7','Codec.7'], I2S_IN:['ESP32.15','Codec.8'], SDA:['ESP32.16','Codec.18'], SCL:['ESP32.17','Codec.19'],
    HEARTBEAT:['ESP32.11','R1.1'], HB2:['R1.2','C1.plus'], X:['C1.minus','D1.K','D2.A'], Y:['D2.K','C2.plus','R2.1','R3.1'],
    BASE:['R3.2','Q1.B'], LEDK:['Q1.C','U1.K'], PTT_EN:['ESP32.10','R4.1','R5.1'], LEDA:['R4.2','U1.A'],
    RX_SEC:['T1.s1','R7.1','RV1.1'], LINE_IN:['RV1.w','Codec.LINEIN'], LINE_OUT:['RV2.1','Codec.LINEOUT'], TX_W:['RV2.w','R8.1'], TX_PRI:['R8.2','T2.p1'],
    R_PTT:['U1.C','Cable.PTT'], R_GND:['U1.E','T1.p2','T2.s2','R9.2','Cable.GND'],
    R_RX:['Cable.RX','C3.plus'], R_N1:['C3.minus','R6.1'], R_T1:['R6.2','T1.p1'], R_T2:['T2.s1','R9.1','C4.minus'], R_MIC:['C4.plus','Cable.MIC']
  }
};
if (typeof module !== 'undefined') module.exports = BUILD;
