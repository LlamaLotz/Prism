import { describe, expect, it } from 'vitest';
import { plainPassage } from './plainPassage';

describe('plainPassage', () => {
  it('turns tables into their cells', () => {
    expect(plainPassage('| Pick | Battery |\n| --- | :---: |\n| A1 | 10 h |')).toBe('Pick · Battery A1 · 10 h');
    expect(plainPassage('| Pick | Battery | --- |')).toBe('Pick · Battery');
    expect(plainPassage('Pick | Battery\n--- | ---\nA1 | 10 h')).toContain('Battery');
    expect(plainPassage('Pick | Battery\n--- | ---\nA1 | 10 h')).not.toContain('---');
  });

  it('drops heading marks, bullets, rules and link syntax', () => {
    expect(plainPassage('## 2. Best budget pick')).toBe('2. Best budget pick');
    expect(plainPassage('Intro text. ## 2. Best pick')).toBe('Intro text. 2. Best pick');
    expect(plainPassage('- one\n* two\n---\n+ three')).toBe('one two three');
    expect(plainPassage('See [the guide](https://example.com/a_(b)) and ![a chart](/c.png).')).toBe('See the guide and a chart.');
    expect(plainPassage('Read [more](https://example.com/very-long')).toBe('Read more');
    expect(plainPassage('The **best** one')).toBe('The best one');
  });

  it('leaves ordinary text alone', () => {
    for (const text of [
      'C# and F# are .NET languages.',
      'The shell pipes a | b into the next command.',
      '-5 °C overnight, then 3 - 4 degrees.',
      'Issue # 12 is still open.',
      '|x| is the absolute value of x.',
      'Call items[0](value) to run it.',
      '2 ** 8 is 256 and a ** b too.',
      'Citations [1][2] stay.',
    ]) expect(plainPassage(text)).toBe(text);
  });
});
