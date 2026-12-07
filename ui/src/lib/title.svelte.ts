// The page title: the page or screen title plus the context.
// See `design/screens#accessibility`.

class Title {
  text = $state('Bembel');

  set(text: string): void {
    this.text = text;
  }
}

export const title = new Title();
