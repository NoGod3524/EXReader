// SPDX-License-Identifier: MIT
// Original drawings on a 120 × 100 grid. The folded book in PDF takes its
// planes from EXReader's desktop mark. Small icons omit fine interior detail.
export function mark({id, light: a, mid: b, deep: c}, small = false) {
  const grad = 'url(#ink)', white = '#fff', tint = 'url(#pale)';
  const path = (d, fill = grad) => '<path fill-rule="evenodd" fill="' + fill + '" d="' + d + '"/>';
  const stroke = (d, width, color = b) => '<path d="' + d +
    '" fill="none" stroke="' + color + '" stroke-width="' + width +
    '" stroke-linecap="round" stroke-linejoin="round"/>';
  const box = (x,y,w,h,r,fill = grad) =>
    `<rect x="${x}" y="${y}" width="${w}" height="${h}" rx="${r}" fill="${fill}"/>`;
  const oval = (cx,cy,rx,ry,fill = grad) =>
    `<ellipse cx="${cx}" cy="${cy}" rx="${rx}" ry="${ry}" fill="${fill}"/>`;
  const disc = (x,y,r,fill) => oval(x,y,r,r,fill);
  const move = (transform, shape) => '<g transform="' + transform + '">' + shape + '</g>';
  const fine = s => small ? '' : s;
  const bars = (values, x, y, w, gap, r, color) => values.map((height,i) =>
    box(x + (w+gap)*i, y-height/2, w, height, r, color || (i%2 ? b : grad))).join('');
  const book = path('M3 22Q28 16 60 33Q92 16 117 22V82Q90 80 60 96Q30 80 3 82Z', c) +
    path('M10 10Q35 9 57 24V85Q34 71 10 71Z', grad) +
    path('M63 24Q85 9 110 10V71Q86 71 63 85Z', a) +
    path('M57 24Q60 26 63 24V85Q60 87 57 85Z', white);
  const quill = path('M17 93 28 68C19 39 48 5 109 4C108 21 103 34 95 45L72 48 87 55Q66 79 37 76L22 97Z') +
    path('M30 73Q55 38 101 10L46 63 36 77 22 97 17 93Z', c) +
    path('M109 4Q68 18 30 73Q21 35 63 16Q79 7 109 4Z', a);
  const type = path('M7 10H113V41H103Q100 23 83 23H72V74Q72 83 89 83V93H31V83Q48 83 48 74V23H37Q20 23 17 41H7Z');
  const ring = '<path fill-rule="evenodd" fill="url(#ink)" d="M108 50A48 47 0 1 1 12 50A48 47 0 1 1 108 50ZM84 50A24 32 0 1 0 36 50A24 32 0 1 0 84 50Z"/>';
  const stack = box(25,1,89,74,9,a)+box(14,12,89,74,9,white)+box(14,12,89,74,9,b)+
    box(0,22,94,79,11,white)+box(3,25,88,73,8,tint);
  const zipper = (x, y, scale) => move(`translate(${x} ${y}) scale(${scale})`,
    path('M0 0H13V8H24V16H11V24H24V32H11V40H0V32H10V24H0V16H10V8H0Z',c)+
    path('M3 43H21L29 75Q31 85 21 85H3Q-7 85-5 75Z')+box(5,65,14,10,4,white));
  const camera = box(4,23,112,69,14)+path('M29 26 38 10Q40 7 45 7H75Q80 7 82 10L91 26Z',a)+
    disc(60,57,25,white)+disc(60,57,16,c)+fine(disc(102,36,5,white)+disc(65,52,5,a));
  const hills = path('M2 84 41 34 68 64 87 41 118 84Z',a)+
    path('M2 84 41 34 66 84Z')+path('M42 84 87 41 118 84Z',c);
  const code = stroke('M32 21 5 50 32 79M88 21 115 50 88 79',13,c);
  const note = (x,y) => move(`translate(${x} ${y}) rotate(-16)`,oval(0,0,19,14,c));
  switch (id) {
    case 'pdf':
      return path('M1 23 56 37 60 99 1 80Z','#fb7547') +
        path('M119 23 65 37 60 99 119 80Z',grad) +
        path('M11 6 55 23 60 99 37 48Z','#e63331') +
        path('M103 0 64 25 60 99 79 44Z','#ffac52') +
        path('M26 63 60 99 43 47Z',c) +
        path('M79 44 119 23 60 99Z',b);
    case 'epub':
      return book + path('M83 10Q91 8 99 8V46L91 39 83 47Z',small ? c : '#ffad38') +
        fine(stroke('M21 29Q35 30 46 37M21 43Q35 44 46 51',4,white));
    case 'docx':
      return box(7,10,74,11,5.5,a) + box(7,33,88,11,5.5,b) +
        box(7,56,47,11,5.5,c) + box(7,79,31,11,5.5,c) +
        move('rotate(39 84 61)',box(72,13,24,69,4,grad) +
          path('M72 79H96L84 101Z',c)+path('M72 25H96V31H72Z',white)+
          fine(path('M75 33H81V77H75Z','#8ac8ff')));
    case 'ppt':
      return path('M54 10A43 43 0 1 0 97 53H54Z') +
        path('M62 2V45H105A43 43 0 0 0 62 2Z',a) +
        path('M54 53 97 53A43 43 0 0 1 81 86Z',c);
    case 'pptx':
      return box(9,13,102,65,8,grad)+box(2,5,116,12,6,c) +
        stroke('M60 77V92M38 96 60 85 82 96',7,c)+
        box(27,46,14,18,3,white)+box(53,35,14,29,3,white)+box(79,23,14,41,3,white);
    case 'txt':
      return box(5,12,110,11,5.5,c)+box(5,34,80,11,5.5,b)+
        box(5,56,100,11,5.5,b)+box(5,78,59,11,5.5,a);
    case 'rtf':
      return path('M9 72 55 4H74L87 72H68L66 57H39L30 72ZM47 44H64L61 21Z')+
        path('M5 81Q46 73 113 83L101 94Q44 85 9 95Z',c) + disc(100,63,9,a);
    case 'html':
      return code+stroke('M70 9 50 91',13,a);
    case 'htm':
      return box(1,7,118,87,11,grad)+box(9,28,102,57,5,white)+
        fine(disc(16,17,3,white)+disc(27,17,3,white))+
        move('translate(23 28) scale(.62 .56)',code);
    case 'xhtml':
      return stroke('M30 23 7 50 30 77 M90 23 113 50 90 77',12,b)+
        stroke('M48 28 72 72M72 28 48 72',10,c);
    case 'fb2':
      return quill+fine(stroke('M46 91H100',6,a));
    case 'fbz':
      return move('translate(-8 8) scale(.81)',quill)+zipper(94,13,.89);
    case 'mobi':
      return box(20,0,80,100,12,grad)+box(28,8,64,72,6,white)+
        disc(60,90,5,white)+disc(71,26,9,'#ffb92b')+
        path('M32 65 52 33 76 65Z',a)+path('M43 68 73 42 88 58V71H32Z',c);
    case 'cbz':
      return path('M6 40C6 17 29 4 58 4C87 4 112 17 112 40C112 64 88 79 58 79H48L19 97 23 70Q6 58 6 40Z')+
        path('M56 15H77L61 36H79L48 73 55 47H39Z',white) +
        fine(path('M100 78 111 72 116 89Z',a));
    case 'azw':
      return path('M81 3C41 17 51 68 99 63Q108 62 114 58C95 110 12 104 12 48Q12 2 81 3Z') +
        path('M89 9 94 25 110 31 94 37 89 53 83 37 67 31 83 25Z','#ffb632');
    case 'azw3':
      return disc(80,29,23,'#ffb454') +
        path('M2 79 44 13 70 54 88 37 118 79 60 99Z',a) +
        path('M2 79 44 13 60 99Z',b)+path('M60 99 88 37 118 79Z',grad) +
        path('M2 79 35 51 60 99 86 67 118 79 60 99Z',c);
    case 'kf8':
      return path('M8 25 62 46 112 25V80L62 99 8 80Z',grad) +
        path('M19 9 58 32 62 99 19 61Z',a)+path('M104 4 65 32 62 99 104 61Z',c)+
        path('M78 4 50 23 62 99 78 33Z',white) + path('M74 0 54 19 62 94Z',b);
    case 'prc':
      return box(11,0,76,100,13,grad) + box(19,10,60,58,5,white) +
        fine(stroke('M29 26H67M29 39H55M29 52H60',5,b))+
        disc(49,84,8,white)+box(24,81,9,6,2,a)+box(65,81,9,6,2,a)+
        path('M106 8Q119 6 118 15L101 79 91 91 91 75Z',c);
    case 'zip': return path('M12 12H108V90H12Z',tint)+
        path('M12 12H40V90H12ZM80 12H108V90H80Z',a)+zipper(48,7,1.02);
    case '7z':
      return box(8,8,104,23,6,a)+box(8,37,104,23,6,b)+box(8,66,104,23,6,c)+
        box(48,3,24,91,4,white)+box(53,4,14,88,3,b)+box(42,31,36,33,6,c)+box(52,42,16,11,2,white);
    case 'png':
      return box(5,6,110,86,9,tint)+
        fine(path('M12 12H31V31H12ZM31 31H50V50H31ZM50 12H69V31H50ZM12 50H31V69H12Z',white))+
        disc(87,29,12,'#ffb435')+move('translate(5 5) scale(.91)',hills);
    case 'jpg': return camera;
    case 'jpeg':
      return move('rotate(-10 56 51)', box(6,6,94,78,7,a)) +
        box(17,15,103,84,8,white)+box(21,19,95,76,6,tint)+
        disc(49,41,11,b)+path('M26 82 52 56 64 66 85 37 111 72V90H26Z')+
        path('M56 90 85 37 111 72V90Z',c);
    case 'gif': {
      const holes = [0,1,2,3].map(i =>
        box(11,13+i*21,10,11,2,white)+box(99,13+i*21,10,11,2,white)).join('');
      return box(3,5,114,90,10)+holes+path('M45 23 87 50 45 77Z',white);
    }
    case 'bmp':
      return [[0,0,b],[1,0,a],[3,0,c],[0,1,a],[2,1,b],[3,1,a],
        [0,2,c],[1,2,b],[2,2,a],[1,3,c],[2,3,b],[3,3,c]]
        .map(([x,y,color]) => box(11+x*25,1+y*25,22,22,3,color)).join('');
    case 'webp':
      return path('M34 13H108Q118 13 115 24L98 82Q96 89 88 89H15Q7 89 10 80L27 21Q29 13 34 13Z')+
        path('M21 78 52 44 65 61 83 48 89 78Z',white)+disc(85,33,10,white)+
        stroke('M8 30H43M4 50H30',9,a);
    case 'tif':
      return stroke('M9 33V9H36M84 9H111V33M9 67V91H36M84 91H111V67',9,c)+
        move('translate(18 13) scale(.7)',hills)+disc(76,35,10);
    case 'tiff':
      return stack+move('translate(6 27) scale(.68)',hills)+disc(65,44,9,b);
    case 'avif':
      return path('M2 33 28 6H92L118 33 60 97Z',a)+path('M2 33H118L60 97Z',c)+
        path('M2 33 28 6 41 33 60 97Z',b)+path('M60 6 80 33H40Z',white)+
        path('M40 33H80L60 97Z',grad)+path('M92 6 118 33H80Z',b);
    case 'svg':
      return stroke('M10 54Q10 11 60 11Q110 11 110 54M10 11H110',6,b)+
        box(2,46,16,16,3,c)+box(102,46,16,16,3,c)+disc(10,11,8,a)+disc(110,11,8,a)+
        path('M60 21 89 65 77 83H43L31 65Z')+path('M56 20H64V55H56Z',white)+
        disc(60,58,9,white)+box(39,87,42,11,4,c);
    case 'wav':
      return bars([24,62,94,48,26,70,43,20],2,50,11,4,5.5);
    case 'flac':
      return bars([35,63,93,47,73,43,23],4,50,11,5,5,a)+
        path('M60 3 106 50 60 97 14 50Z')+
        stroke('M32 50H46L54 34 65 66 73 50H88',7,white);
    case 'mp3':
      return path('M56 4Q79 16 94 25Q115 40 99 61Q96 43 70 39V77H56Z')+
        move('rotate(-18 46 79)',oval(46,79,25,18,c));
    case 'aac':
      return disc(60,50,13,c)+
        stroke('M38 25Q16 50 38 75M82 25Q104 50 82 75',12,b)+
        stroke('M24 9Q-12 50 24 91M96 9Q132 50 96 91',11,a);
    case 'm4a':
      return path('M33 19 105 2V67H92V28L46 39V81H33Z')+note(27,82)+note(86,68);
    case 'm4b':
      return stroke('M9 63V55C9 -5 111 -5 111 55V63',12,b)+
        box(2,48,22,39,9,c)+box(96,48,22,39,9,c)+
        move('translate(27 39) scale(.55 .6)',book);
    case 'ttf': return type;
    case 'otf': return ring;
    case 'ttc': return stack+move('translate(8 27) scale(.65 .67)',type);
    case 'otc': return stack+move('translate(8 28) scale(.65 .67)',ring);
    default: throw new Error('No artwork for .' + id);
  }
}
