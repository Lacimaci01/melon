/* The engine host is started with -app, so resource:///modules/ is this
 * folder. Gecko's NetErrorParent (toolkit/actors) imports Firefox's HomePage
 * module from there when "Go Back" is pressed on an error page that has no
 * previous page, and asks it where to go. Melon's start page is native and
 * cannot be loaded by Gecko, so the answer is a blank page. */

export const HomePage = {
  getForErrorPage(_win) {
    return "about:blank";
  },
};
