import DefaultTheme from "vitepress/theme";
import type { Theme } from "vitepress";
import GuideHome from "./GuideHome.vue";
import GuideShot from "./GuideShot.vue";
import "./style.css";

export default {
  extends: DefaultTheme,
  enhanceApp({ app }) {
    app.component("GuideHome", GuideHome);
    app.component("GuideShot", GuideShot);
  },
} satisfies Theme;
