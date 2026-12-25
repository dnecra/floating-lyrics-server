import '@fontsource-variable/inter-tight';
import '@fontsource-variable/geist-mono';
import './app.css';
import { mount } from 'svelte';
import App from './App.svelte';

mount(App, {
	target: document.getElementById('app')!
});
