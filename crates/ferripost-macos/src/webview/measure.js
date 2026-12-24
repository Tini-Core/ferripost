// Fits the mail to the width of its view and answers its height. The app runs
// this in a world of its own, again and again while images arrive.
(() => {
  const page = document.documentElement;
  const mail = document.body;
  if (!page || !mail) return 0;

  // An image that is narrower than its sender wanted keeps its proportions.
  const images = [...document.images];
  const size = (image) => image.getBoundingClientRect();
  mail.style.zoom = "";
  for (const image of images) {
    if (image.dataset.fitted !== undefined) {
      image.style.height = image.dataset.fitted;
      delete image.dataset.fitted;
    }
  }
  const limits = images.map((image) => image.style.maxWidth);
  for (const image of images) image.style.maxWidth = "none";
  const wanted = images.map(size);
  images.forEach((image, index) => (image.style.maxWidth = limits[index]));
  const shown = images.map(size);
  images.forEach((image, index) => {
    if (shown[index].width > 0 && shown[index].width < wanted[index].width - 1) {
      image.dataset.fitted = image.style.height;
      image.style.height = `${(wanted[index].height * shown[index].width) / wanted[index].width}px`;
    }
  });

  // A mail that is too wide gets smaller, but stays readable. What is still too
  // wide then moves sideways.
  const SMALLEST = 0.5;
  // One pixel more is only rounding.
  const tooWide = () => page.scrollWidth > page.clientWidth + 1;
  const margin = parseFloat(getComputedStyle(mail).paddingRight) || 0;
  let zoom = 1;
  for (let round = 0; round < 3 && tooWide() && zoom > SMALLEST; round++) {
    zoom = Math.max(SMALLEST, (zoom * page.clientWidth) / (page.scrollWidth + margin * zoom));
    mail.style.zoom = zoom;
  }
  const height = Math.ceil(page.getBoundingClientRect().height);
  // Room for the bar to move it with, where the system shows one.
  const bar = tooWide() ? 16 : 0;
  return height + bar;
})()
