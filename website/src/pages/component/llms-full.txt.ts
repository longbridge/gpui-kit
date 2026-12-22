import type { APIRoute } from 'astro';
import { llmsBundleResponse } from '../../lib/llms';

export const GET: APIRoute = () => llmsBundleResponse({ locale: 'en', section: 'component' });
